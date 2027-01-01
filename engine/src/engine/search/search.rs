use super::*;
use std::{sync::{atomic::{Ordering::*, AtomicBool, AtomicI16, AtomicU64, AtomicU8}, Arc, Mutex}, thread::{self, JoinHandle}, time::{Duration, Instant}};

/// Nodes between two publications of a helper thread's node count
pub const NODE_PUBLISH_INTERVAL: u128 = 4096;

/// A helper thread's published node count, on its own cache line so that threads don't share one
#[repr(align(64))]
#[derive(Default)]
pub struct NodeSlot(AtomicU64);

#[derive(Clone)]
pub struct Search {
    is_running: Arc<AtomicBool>,
    is_stopping: Arc<AtomicBool>,
    /// True while searching on the opponent's time (go ponder) until ponderhit or stop
    pondering: Arc<AtomicBool>,
    /// Milliseconds after the search start at which ponderhit arrived; the clock runs from there
    ponderhit_ms: Arc<AtomicU64>,
    /// Soft time target of the current search (ms, u64::MAX = none), for the ponderhit report
    soft_ms: Arc<AtomicU64>,
    /// Whether the current search prints UCI output
    printing: Arc<AtomicBool>,
    settings: Arc<Mutex<Settings>>,
    pub tt: Arc<TranspositionTable>,
    pub generation: Arc<Mutex<u8>>,
    /// Per-thread history tables and eval cache, kept between searches (index = thread id)
    tables: Arc<Mutex<Vec<Option<ThreadTables>>>>,
    /// Node counts of the threads (index = thread id), published now and then for the info lines
    node_slots: Arc<Vec<NodeSlot>>,
    /// Searches in a row (this game) that ended with a score of at least the QuickWin option
    win_streak: Arc<AtomicU8>,
    /// The QuickWin option (cp, 0 = off), kept outside the settings lock: read during a search
    quick_win_cp: Arc<AtomicI16>,
    /// Score of the last timed search, for the QuickWin time plan printed at the start
    last_score: Arc<AtomicI16>,
    /// Tablebase probes that found the position in the tables (all threads), for UCI tbhits
    tb_hits: Arc<AtomicU64>,
}

/// QuickWin: the soft target cut for a score at least `from`. QuickWinPct% at `from`, falling linearly
/// to QuickWinMinPct% at QuickWinFull cp and above (mates and tablebase wins included), in steps of 5%
/// so the plan only changes now and then. Never below QuickWinFloor ms (or the full target if that is
/// shorter): the saving is in the longer time controls, short games keep their time.
/// The QuickWin target as a percentage of the uncut soft target (for the time lines), rounded
pub fn quick_win_pct(soft: u128, full: u128) -> u128 {
    (soft * 100 + full / 2) / full.max(1)
}

pub fn quick_win_cut(soft: u128, score: i16, from: i16) -> u128 {
    let (hi, lo) = (QUICK_WIN_PCT.get() as i64, QUICK_WIN_MIN_PCT.get() as i64);
    let full = (QUICK_WIN_FULL.get() as i64).max(from as i64 + 1);
    let over = (score as i64).min(full) - from as i64;
    let pct = (hi - (hi - lo) * over / (full - from as i64)) / 5 * 5;
    let floor = soft.min(QUICK_WIN_FLOOR.get() as u128);
    (soft * pct.clamp(1, 100) as u128 / 100).max(floor)
}

impl Search {
    pub fn new(settings: Settings) -> Self {
        let tt = TranspositionTable::new(settings.transposition_table_mb);
        Self {
            is_running: Arc::new(AtomicBool::new(false)),
            is_stopping: Arc::new(AtomicBool::new(false)),
            pondering: Arc::new(AtomicBool::new(false)),
            ponderhit_ms: Arc::new(AtomicU64::new(0)),
            soft_ms: Arc::new(AtomicU64::new(u64::MAX)),
            printing: Arc::new(AtomicBool::new(false)),
            settings: Arc::new(Mutex::new(settings)),
            tt: Arc::new(tt),
            generation: Arc::new(Mutex::new(0)),
            tables: Arc::new(Mutex::new(Vec::new())),
            node_slots: Arc::new((0..256).map(|_| NodeSlot::default()).collect()),
            win_streak: Arc::new(AtomicU8::new(0)),
            quick_win_cp: Arc::new(AtomicI16::new(settings.quick_win)),
            last_score: Arc::new(AtomicI16::new(0)),
            tb_hits: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn update_settings(&mut self, new_settings: Settings) {
        // New tt if size changed
        if new_settings.transposition_table_mb != self.settings.lock().unwrap().transposition_table_mb {
            self.tt = Arc::new(TranspositionTable::new(new_settings.transposition_table_mb));
        }

        *self.settings.lock().unwrap() = new_settings;
        self.quick_win_cp.store(new_settings.quick_win, Relaxed);
    }

    /// Forget the per-thread tables (new game)
    pub fn clear_tables(&self) {
        self.tables.lock().unwrap().clear();
        self.win_streak.store(0, Relaxed);
    }

    /// QuickWin: the score from which this search may take less time, when the option is on and the
    /// last QuickWinMoves searches all ended at least that far ahead (a clearly won game)
    pub fn quick_win_from(&self) -> Option<i16> {
        let cp = self.quick_win_cp.load(Relaxed);
        (cp > 0 && self.win_streak.load(Relaxed) as i32 >= QUICK_WIN_MOVES.get()).then_some(cp)
    }

    /// The soft target planned at the start of a search: cut by QuickWin when the last search was
    /// clearly won (the search may change it when the score moves, and then prints the new target)
    pub fn planned_soft(&self, meta: &SearchArgs) -> u128 {
        let last = self.last_score.load(Relaxed);
        match self.quick_win_from() {
            Some(from) if meta.soft_target < INFINITE_TIME && last >= from => quick_win_cut(meta.soft_target, last, from),
            _ => meta.soft_target,
        }
    }

    /// Marks the search as running, before its thread starts. The UCI loop calls this on its own
    /// thread before spawning `run`: a stop or ponderhit that arrives right after the go then
    /// can't be lost (it used to be overwritten when the new thread set this state itself).
    pub fn begin(&self, meta: &SearchArgs, print: bool) {
        self.ponderhit_ms.store(0, Relaxed);
        // go infinite waits for stop like a ponder search does (UCI: no bestmove before stop)
        self.pondering.store(meta.ponder || meta.infinite, Relaxed);
        self.is_stopping.store(false, Relaxed);
        self.printing.store(print, Relaxed);
        self.soft_ms.store(if meta.soft_target < INFINITE_TIME { self.planned_soft(meta) as u64 } else { u64::MAX }, Relaxed);
        self.is_running.store(true, Release);
    }

    /// Searches and returns the stats (begin + run)
    pub fn start<E: Evaluator + Send + Copy + 'static>(&self, game: Game, meta: SearchArgs, print: bool, evaluator: E) -> SearchStats {
        self.begin(&meta, print);
        self.run(game, meta, print, evaluator)
    }

    /// The search itself; `begin` must have been called first
    pub fn run<E: Evaluator + Send + Copy + 'static>(&self, game: Game, meta: SearchArgs, print: bool, evaluator: E) -> SearchStats {
        let pos = game.pos;
        let timed = meta.time_target < INFINITE_TIME;
        // The time plan of this move, for GUIs and logs: the soft target (stretched or shortened by
        // best-move stability), the hard limit and the opponent-clock bonus. Milliseconds.
        if print && timed {
            if meta.soft_target < INFINITE_TIME {
                let soft = self.planned_soft(&meta);
                println!("info string time soft {soft} hard {} oppbonus {}{}", meta.time_target, meta.opp_bonus,
                    if soft < meta.soft_target { format!(" quickwin {}", quick_win_pct(soft, meta.soft_target)) } else { String::new() });
            } else {
                println!("info string time hard {}", meta.time_target);
            }
        }
        for slot in self.node_slots.iter() {
            slot.0.store(0, Relaxed);
        }
        self.tb_hits.store(0, Relaxed);

        // Checkmate or stalemate: nothing to search. Answer at once, as Stockfish does
        // (still only after ponderhit or stop when pondering: exactly one bestmove per go)
        if pos.generate_moves().next().is_none() {
            let mated = pos.is_in_check();
            if print {
                println!("info depth 0 score {}", if mated { "mate 0" } else { "cp 0" });
            }
            while self.pondering.load(Relaxed) {
                thread::sleep(Duration::from_millis(1));
            }
            self.is_stopping.store(false, Relaxed);
            self.is_running.store(false, Release);
            if print {
                println!("bestmove (none)");
            }
            return SearchStats { nodes: 0, tt_hits: 0, time: 0, best_move: None, ponder_move: None, score: if mated { -MATE_VALUE } else { 0 } };
        }

        // A tablebase position: play the tables' move at once. It keeps the exact result under the
        // 50-move rule (a win is converted in time, a draw held). "info string syzygy win|draw|loss"
        // tells a GUI or bot that the result is certain (Abra offers and accepts draws on it).
        if let Some((m, wdl)) = syzygy::probe_root(&pos).filter(|_| meta.tablebases) {
            let score = wdl.score(0);
            if print {
                println!("info string syzygy {}", wdl.name());
                println!("info depth 1 score {}{} nodes 0 tbhits 1 time 0 pv {m}", score_str(score),
                    if score == 0 && nnue_show_wdl() { " wdl 0 1000 0".to_string() } else { wdl_str(score, &pos) });
            }
            while self.pondering.load(Relaxed) {
                thread::sleep(Duration::from_millis(1));
            }
            self.is_stopping.store(false, Relaxed);
            self.is_running.store(false, Release);
            if print {
                println!("bestmove {m}");
            }
            return SearchStats { nodes: 0, tt_hits: 0, time: 0, best_move: Some(m), ponder_move: None, score };
        }

        // Spawn worker threads
        let mut workers = Vec::new();
        let mut results: Vec<SearchStats> = Vec::new();
        // Read once: the lock must not be held while the threads run (in a browser the search runs
        // inside this loop, and a second lock there would panic)
        let threads = self.settings.lock().unwrap().threads;
        for t in 0..threads {
            let search = self.clone();
            let meta = meta.clone();
            let history = game.history.clone();
            let e = evaluator.clone();

            let work = move || {
                let saved = search.tables.lock().unwrap().get_mut(t as usize).and_then(|s| s.take());
                let mut context = SearchContext::with_tables(search, meta, pos, Instant::now(), print, saved);
                context.history = history;
                context.thread_id = t;
                let stats = if t == 0 {
                    run_search::<true, E>(&mut context, t, e)
                } else {
                    run_search::<false, E>(&mut context, t, e)
                };
                let kept = context.take_tables();
                let mut tables = context.search.tables.lock().unwrap();
                if tables.len() <= t as usize {
                    tables.resize_with(t as usize + 1, || None);
                }
                tables[t as usize] = Some(kept);
                stats
            };

            // A browser has no threads to start, and one thread needs none (datagen starts a
            // search per move): search right here
            if cfg!(target_family = "wasm") || threads == 1 {
                results.push(work());
                break;
            }
            let h: JoinHandle<SearchStats> = thread::spawn(work);
            workers.push(h);
        }

        // Wait for all threads to terminate and combine results
        // A panicking thread must not take the engine down with it: report it, stop the other
        // threads (only the main thread stops them normally) and still answer with a move.
        results.extend(workers.into_iter().enumerate().map(|(t, w)| {
            let stats = w.join().unwrap_or_else(|err| {
                eprintln!("info string search thread {t} panicked: {err:?}");
                SearchStats { nodes: 0, tt_hits: 0, time: 0, best_move: None, ponder_move: None, score: 0 }
            });
            if t == 0 {
                self.halt();
            }
            stats
        }));
        let stats = results;
        // The move comes from the main thread (thread 0); helpers only feed the shared TT
        let master_move = stats[0].best_move;
        let ponder_move = stats[0].ponder_move;
        let master_score = stats[0].score;
        let mut result: SearchStats = stats.into_iter().sum();
        // Normally the main thread's move; a helper's only if the main thread produced none
        if master_move.is_some() {
            result.best_move = master_move;
            result.ponder_move = ponder_move;
            result.score = master_score;
        }

        // A ponder search that finished early must not answer before ponderhit or stop
        while self.pondering.load(Relaxed) {
            thread::sleep(Duration::from_millis(1));
        }

        // QuickWin: count the searches in a row that ended clearly won
        let quick_win = self.quick_win_cp.load(Relaxed);
        if quick_win > 0 && timed {
            let streak = if result.score >= quick_win { self.win_streak.load(Relaxed).saturating_add(1) } else { 0 };
            self.win_streak.store(streak, Relaxed);
            self.last_score.store(result.score, Relaxed);
        }

        self.is_stopping.store(false, Relaxed);
        self.is_running.store(false, Release);

        // Take the first legal move if the search didn't provide one; none at all in checkmate or
        // stalemate, where the answer is "bestmove (none)" (as Stockfish does) instead of a panic
        let best_move = result.best_move.or_else(|| pos.generate_moves().next());

        if print {
            match (best_move, result.ponder_move) {
                (None, _) => println!("bestmove (none)"),
                (Some(b), Some(p)) if result.best_move.is_some() => println!("bestmove {} ponder {}", b, p),
                (Some(b), _) => println!("bestmove {}", b),
            }
        }

        // Increment generation
        let mut gen = *self.generation.lock().unwrap() + 1;
        if gen >= 64 { gen = 0 }; // Wrap around
        *self.generation.lock().unwrap() = gen;

        result
    }

    pub fn stop(&self) {
        if self.is_running() {
            self.is_stopping.store(true, Relaxed);
        }
        self.pondering.store(false, Relaxed);
    }

    /// Stop the worker threads (time or node limit, or the main thread finished) without ending a ponder
    pub fn halt(&self) {
        if self.is_running() {
            self.is_stopping.store(true, Relaxed);
        }
    }

    /// The opponent played the expected move: continue the search as a normal timed search
    pub fn ponderhit(&self, elapsed_ms: u64) {
        self.ponderhit_ms.store(elapsed_ms, Relaxed);
        self.pondering.store(false, Relaxed);
        // How much of the pondering counts as already used (see SearchContext::elapsed_ms)
        let soft = self.soft_ms.load(Relaxed);
        if self.printing.load(Relaxed) && soft != u64::MAX {
            let credit = (elapsed_ms * TM_PONDER_CREDIT.get() as u64 / 100).min(soft);
            println!("info string time ponderhit {elapsed_ms} credit {credit}");
        }
    }

    pub fn is_pondering(&self) -> bool {
        self.pondering.load(Relaxed)
    }

    pub fn ponderhit_ms(&self) -> u128 {
        self.ponderhit_ms.load(Relaxed) as u128
    }

    pub fn is_running(&self) -> bool {
        self.is_running.load(Acquire)
    }

    pub fn is_stopping(&self) -> bool {
        self.is_stopping.load(Relaxed)
    }

    /// Publish a thread's node count (helpers do this every NODE_PUBLISH_INTERVAL nodes)
    #[inline]
    pub fn publish_nodes(&self, thread_id: u8, nodes: u128) {
        self.node_slots[thread_id as usize].0.store(nodes as u64, Relaxed);
    }

    /// The helper threads' node counts as last published
    pub fn helper_nodes(&self) -> u128 {
        self.node_slots[1..].iter().map(|s| s.0.load(Relaxed) as u128).sum()
    }
}

fn score_str(score: i16) -> String {
    if score >= -MATE_VALUE && score < -MATE_BOUND {
        format!("mate {}", -(score + MATE_VALUE) / 2 - 1)
    } else if score <= MATE_VALUE && score > MATE_BOUND {
        format!("mate {}", (MATE_VALUE - score) / 2 + 1)
    } else {
        format!("cp {}", score)
    }
}

pub fn run_search<const IS_MASTER: bool, E: Evaluator + Copy>(context: &mut SearchContext, thread_id: u8, evaluator: E) -> SearchStats {
    let pos = context.pos;

    let mut best_move = Option::None;
    let mut ponder_move: Option<Move> = None;
    let (mut alpha, mut beta) = (-INFINITY, INFINITY);
    // Time management: iterations the best move has stayed the same, and the previous score
    let mut stable_iters = 0usize;
    let mut prev_score: Option<i16> = None;
    let mut last_score: i16 = 0;

    let root_in_check = pos.is_in_check();
    // QuickWin: in a game that has been clearly won for some moves, the soft target is cut to
    // QuickWinPct% while the score stays at least this high
    let quick_win_from = if IS_MASTER { context.search.quick_win_from() } else { None };
    // The soft target last printed ("info string time soft"): printed again only when it changes
    let mut printed_soft = if IS_MASTER { context.search.planned_soft(&context.search_meta) } else { 0 };

    // Iterative deepening loop
    for depth in (thread_id % 4 + 1)..=(context.search_meta.max_depth) {
        context.root_depth = depth;
        context.seldepth = 0;
        // Run initial search with narrow search (Except first time)
        let mut score = negamax::<IS_MASTER, E>(&pos, alpha, beta, depth, 0, root_in_check, context, &evaluator);

        // Widening aspiration window
        let mut alpha_mult: i32 = 1;
        let mut beta_mult = 1;
        loop {
            if context.search.is_stopping() {
                break;
            }

            if score <= alpha {
                // Widen window alpha side
                alpha_mult *= ASPIRATION_WINDOW_MULT;
                alpha = (score as i32 - alpha_mult * ASP_WINDOW.get()).max(-INFINITY as i32) as i16;
                score = negamax::<IS_MASTER, E>(&pos, alpha, beta, depth, 0, root_in_check, context, &evaluator);
            } else if score >= beta {
                // Widen window beta side
                beta_mult *= ASPIRATION_WINDOW_MULT;
                beta = (score as i32 + beta_mult * ASP_WINDOW.get()).min(INFINITY as i32) as i16;
                score = negamax::<IS_MASTER, E>(&pos, alpha, beta, depth, 0, root_in_check, context, &evaluator);

            } else {
                // Succcessful search
                // Reset window for next iteration
                (alpha, beta) = (score - ASP_WINDOW.get() as i16, score + ASP_WINDOW.get() as i16);
                break;
            }
        }

        if context.search.is_stopping() {
            // Stopped inside an iteration (time, nodes or stop). A root move that was fully searched
            // in it and raised alpha above the previous best is better than that move: play it rather
            // than throw the iteration away. Cancelled moves never reach the PV table (see negamax).
            // pv_lengths[0] is reset at each root call, so a non-zero length means a move of this
            // (re-)search. Reported in an info line, so that the bestmove matches the last PV.
            if IS_MASTER && best_move.is_some() && context.pv_table.pv_lengths[0] > 0
                && context.pv_table.best_move() != best_move {
                best_move = context.pv_table.best_move();
                ponder_move = if context.pv_table.pv_lengths[0] > 1 { context.pv_table.pv_table[0][1] } else { None };
                last_score = context.root_score;
                if context.is_printing {
                    let nodes = context.nodes + context.search.helper_nodes();
                    let wall = context.start_time.elapsed().as_millis();
                    println!("info score {}{} depth {depth} seldepth {} nodes {nodes} nps {} hashfull {} tbhits {} time {wall} pv {}",
                        score_str(last_score), wdl_str(last_score, &context.pos), context.seldepth.max(depth), nodes * 1000 / wall.max(1),
                        context.search.tt.hashfull(context.tt_age), context.search.tb_hits.load(Relaxed), context.pv_table);
                }
            }
            break;
        }
        
        last_score = score;
        let new_best = context.pv_table.best_move();
        stable_iters = if new_best == best_move { stable_iters + 1 } else { 0 };
        best_move = new_best;
        ponder_move = if context.pv_table.pv_lengths[0] > 1 { context.pv_table.pv_table[0][1] } else { None };

        let time = context.elapsed_ms();
        // Nodes of all threads: the main thread's own count plus the helpers' last published counts
        // The printed time is the wall time since the search started, as the nodes are: `time` above is
        // the time-management clock, which stands still while pondering and restarts at ponderhit
        if IS_MASTER && context.is_printing {
            let nodes = context.nodes + context.search.helper_nodes();
            let wall = context.start_time.elapsed().as_millis();
            println!("info score {}{} depth {depth} seldepth {} nodes {nodes} nps {} hashfull {} tbhits {} time {wall} pv {}",
                score_str(score), wdl_str(score, &context.pos), context.seldepth.max(depth), nodes * 1000 / wall.max(1),
                context.search.tt.hashfull(context.tt_age), context.search.tb_hits.load(Relaxed), context.pv_table);
        }

        // Stop early when the best move is stable, use more time when it changes or the score drops
        // QuickWin: from depth 8 on the cut follows the score of the search; before that the scores
        // jump about, and the plan made from the last search's score holds
        let full_soft = context.search_meta.soft_target;
        let soft_target = if quick_win_from.is_none() || depth < 8 {
            printed_soft
        } else {
            match quick_win_from.filter(|&cp| score >= cp) {
                Some(from) => quick_win_cut(full_soft, score, from),
                None => full_soft,
            }
        };
        // A changed plan (the score moved): a short line with the new soft target and its share of the
        // uncut target (quickwin 100: no cut any more). Abra keeps hard limit, bonus and ponder credit
        // from the first line.
        if IS_MASTER && soft_target != printed_soft && soft_target < INFINITE_TIME {
            printed_soft = soft_target;
            context.search.soft_ms.store(soft_target as u64, Relaxed);
            if context.is_printing {
                println!("info string time soft {soft_target} quickwin {}", quick_win_pct(soft_target, full_soft));
            }
        }
        if IS_MASTER && soft_target < context.search_meta.time_target {
            const STABILITY: [u128; 5] = [220, 140, 110, 90, 75];
            let mut scale = STABILITY[stable_iters.min(4)];
            if let Some(prev) = prev_score {
                if (score as i32) < prev as i32 - 30 {
                    scale = scale * 130 / 100;
                }
            }
            if time * 10000 >= soft_target * scale * TM_STOP.get() as u128 {
                break;
            }
        }
        // A mate for us, found in two iterations in a row and with the search at least as deep as the
        // mate is long: searching on only finds a shorter mate, so play it now and save the clock
        // (in a game with a clock only; analysis and go depth search on)
        if IS_MASTER && context.search_meta.time_target < INFINITE_TIME && score > MATE_BOUND
            && prev_score.is_some_and(|p| p > MATE_BOUND) && depth as i16 >= MATE_VALUE - score {
            break;
        }
        // Likewise a tablebase win (not a mate yet) in two iterations in a row: the line wins
        // whatever the search adds, so the clock is better saved
        if IS_MASTER && context.search_meta.time_target < INFINITE_TIME && depth >= 8
            && (TB_WIN_BOUND..=MATE_BOUND).contains(&score)
            && prev_score.is_some_and(|p| (TB_WIN_BOUND..=MATE_BOUND).contains(&p)) {
            break;
        }
        prev_score = Some(score);

        // Soft limit: a new iteration would likely not finish in time
        let soft = TM_SOFT.get() as u128;
        if IS_MASTER && soft > 0 && context.search_meta.time_target < INFINITE_TIME
            && time * 100 >= context.search_meta.time_target.saturating_mul(soft) {
            break;
        }
    }

    // Stop helper threads
    if IS_MASTER {
        context.search.halt();
    } else {
        context.search.publish_nodes(thread_id, context.nodes);
    }

    SearchStats {
        nodes: context.nodes,
        tt_hits: context.tt_hits,
        time: context.start_time.elapsed().as_millis(),
        best_move,
        ponder_move: ponder_move,
        score: last_score,
    }
}

pub fn negamax<const IS_MASTER: bool, E: Evaluator + Copy>(pos: &Position, mut alpha: i16, mut beta: i16, mut depth: u8, ply: u8, in_check: bool, context: &mut SearchContext, evaluator: &E) -> i16 {
    // Stop search if signalled or time ran out
    // (the node limit on every node: quiescence also counts nodes, so a multiple of 2048 can be skipped)
    if IS_MASTER && (context.nodes >= context.search_meta.max_nodes || context.nodes & 2047 == 0 && context.exceeded_time_target()) {
        context.search.halt();
        return 0
    } else if context.search.is_stopping() { // Cancel search
        return 0
    }

    // Maximum ply: the per-ply tables end here. Long check-extension chains can get this deep,
    // and indexing past the end used to panic the search thread (the engine then never answered).
    if ply >= MAX_DEPTH {
        return context.evaluate(pos, ply, *evaluator)
    }

    context.nodes += 1;
    if IS_MASTER {
        context.seldepth = context.seldepth.max(ply);
    } else if context.nodes >= context.next_publish {
        context.next_publish = context.nodes + NODE_PUBLISH_INTERVAL;
        context.search.publish_nodes(context.thread_id, context.nodes);
    }

    // Initialize PV table entry
    context.pv_table.pv_lengths[ply as usize] = ply as usize;

    // Mate distance pruning
    beta = beta.min(MATE_VALUE - ply as i16);
    alpha = alpha.max(-MATE_VALUE + ply as i16);
    if alpha >= beta { 
        return alpha;
    }

    // Detect 50 move rule, 3 fold repetition and insufficient material draws.
    // A checkmate on the 100th half move still counts as mate (FIDE 9.3), so that case is left to the search.
    if ply > 0 && (context.history.is_repetition(pos.half_moves, 3) || pos.is_insufficient_material()
        || (pos.half_moves >= 100 && !(in_check && pos.generate_moves().len() == 0))) {
        return 0
    }

    // Check extension (in_check is computed by the caller, which needs it anyway)
    debug_assert_eq!(in_check, pos.is_in_check());
    if in_check {
        depth += 1
    };

    // Run quiescence search if the desired depth is reached
    if depth == 0 || ply >= MAX_DEPTH as u8 {
        context.nodes -= 1; // Adjust node count to avoid double counting
        return quiescence(pos, alpha, beta, ply, in_check, context, *evaluator);
    };
    
    // Check if we are in a PV node
    let is_pv = (beta as i32 - alpha as i32) > 1;

    // Probe transposition table
    // In a singular verification search this move is skipped, and the TT is neither used nor written
    let excluded = context.excluded[ply as usize];
    let mut tt_move = Move::NULL;
    let mut tt_bound: Option<(i16, HashFlag, u8)> = None;
    if let Some(entry) = context.search.tt.probe(pos.zobrist_hash, ply).filter(|_| excluded == Move::NULL) {
        context.tt_hits += 1;
        tt_move = entry.best_move;
        tt_bound = Some((entry.score, entry.flag, entry.depth));
        
        // !is_pv, or we get weird stuff happening
        if !is_pv {
            // Adjust mating score
            if entry.depth >= depth {
                match entry.flag {
                    HashFlag::Exact => return entry.score,
                    HashFlag::LowerBound => alpha = alpha.max(entry.score),
                    HashFlag::UpperBound => beta = beta.min(entry.score),
                }

                if alpha >= beta {
                    return entry.score
                }
            }
        }
    }

    // Tablebases: the exact result, right after a capture or pawn move with few pieces left
    // (not at the root, which plays the tables' move directly; see Search::run)
    if ply > 0 && excluded == Move::NULL && context.search_meta.tablebases {
        if let Some(wdl) = syzygy::probe_wdl(pos) {
            context.search.tb_hits.fetch_add(1, Relaxed);
            // Taken as exact. A win could still be a quicker mate, but searching on for it (as a
            // bound) let wide windows replace the result with a normal evaluation; the line wins
            // either way, and once at the root the tables' own moves convert it.
            let score = wdl.score(ply);
            context.search.tt.record(pos.zobrist_hash, Move::NULL, depth.saturating_add(6).min(MAX_DEPTH),
                score, HashFlag::Exact, ply, context.tt_age);
            return score
        }
    }

    // Initialize TT entry hashflag
    let mut hash_flag = HashFlag::UpperBound;

    // Do a static evaluation for later use
    let static_eval = context.corrected_eval(pos, ply, *evaluator);
    let corr_eval = static_eval;

    // Reverse futility pruning
    // Improving: our static eval is higher than at our previous move
    context.eval_stack[ply as usize] = if in_check { EVAL_NONE } else { static_eval };
    let improving = !in_check && ply >= 2 && {
        let prev = context.eval_stack[ply as usize - 2];
        prev != EVAL_NONE && static_eval > prev
    };

    let can_futility_prune = !in_check && !is_pv;
    if can_futility_prune {
        if (depth as i32) <= RFP_MAX_DEPTH.get() && beta.abs() < MATE_BOUND {
            let m = (RFP_MARGIN.get() * (depth as i32 - improving as i32)) as i16;
            if static_eval - m >= beta {
                return static_eval - m
            }
        }
    }

    // Internal iterative reduction
    if tt_move == Move::NULL && excluded == Move::NULL && depth as i32 >= IIR_DEPTH.get() {
        depth -= 1;
    }

    // Null move pruning
    let only_pawns_left = pos.bb(pos.active_color, PieceType::Pawn).pop_count() + 1 == pos.color_bb(pos.active_color).pop_count();
    let can_nmp = !is_pv
        && excluded == Move::NULL
        && !in_check 
        && depth >= NMP_BASE.get() as u8 + 1
        && !only_pawns_left 
        && static_eval >= beta;

    if can_nmp {
        context.nnue_push_null(ply);
        let mut new_pos = *pos;
        new_pos.make_null_move();
        context.search.tt.prefetch(new_pos.zobrist_hash);
        new_pos.half_moves = 0; // Repetitions can't span a null move

        context.history.push(new_pos.zobrist_hash);
        context.move_stack[ply as usize] = STACK_NONE;
        let div = NMP_DEPTH_DIV.get();
        let eval_div = NMP_EVAL_DIV.get();
        let r = NMP_BASE.get() as u8 + if div > 0 { depth / div as u8 } else { 0 }
            + if eval_div > 0 { ((static_eval as i32 - beta as i32) / eval_div).clamp(0, 3) as u8 } else { 0 };
        let score = -negamax::<IS_MASTER, E>(&new_pos, -beta, -beta + 1, depth.saturating_sub(1 + r), ply + 1, false, context, evaluator);
        context.history.pop();

        if context.search.is_stopping() {
            return 0
        }

        if score >= beta {
            return beta
        }
    }

    // ProbCut: a good capture that beats beta by a margin in a reduced search refutes this node
    if !is_pv && !in_check && excluded == Move::NULL && depth as i32 >= PROBCUT_DEPTH.get()
        && beta.abs() < MATE_BOUND
        && !matches!(tt_bound, Some((s, _, d)) if d + 3 >= depth && (s as i32) < beta as i32 + PROBCUT_MARGIN.get()) {
        let pc_beta = (beta as i32 + PROBCUT_MARGIN.get()).min(MATE_BOUND as i32 - 1) as i16;
        let mut captures = MoveList::new();
        pos.generate_captures_into(&mut captures);
        captures.score(pos, context, tt_move, ply);
        while let Some(moove) = captures.pop_best() {
            if !moove.is_capture() || !pos.see_ge(moove, pc_beta as i32 - static_eval as i32) {
                continue
            }
            let (c, p) = pos.piece_at(moove.src());
            context.move_stack[ply as usize] = (p.index(c) * 64 + moove.dst() as usize) as u16;
            context.nnue_push(pos, moove, ply);
            let mut new_pos = *pos;
            new_pos.make_move(moove);
            context.search.tt.prefetch(new_pos.zobrist_hash);
            let gives_check = new_pos.is_in_check();
            context.history.push(new_pos.zobrist_hash);
            let mut v = -quiescence(&new_pos, -pc_beta, -pc_beta + 1, ply + 1, gives_check, context, *evaluator);
            if v >= pc_beta {
                v = -negamax::<IS_MASTER, E>(&new_pos, -pc_beta, -pc_beta + 1, depth.saturating_sub(4), ply + 1, gives_check, context, evaluator);
            }
            context.history.pop();
            if context.search.is_stopping() {
                return 0
            }
            if v >= pc_beta {
                if excluded == Move::NULL {
                    context.search.tt.record(pos.zobrist_hash, moove, depth - 3, v, HashFlag::LowerBound, ply, context.tt_age);
                }
                return v
            }
        }
    }

    // Singular extension: if every other move fails well below the TT score, extend the TT move
    let mut singular_ext = false;
    if ply > 0 && excluded == Move::NULL && depth as i32 >= SINGULAR_DEPTH.get() && tt_move != Move::NULL {
        if let Some((tt_score, tt_flag, tt_depth)) = tt_bound {
            if tt_depth as i32 >= depth as i32 - 3 && tt_flag != HashFlag::UpperBound && tt_score.abs() < MATE_BOUND {
                let s_beta = tt_score - (SINGULAR_MUL.get() * depth as i32 / 16) as i16;
                context.excluded[ply as usize] = tt_move;
                let v = negamax::<IS_MASTER, E>(pos, s_beta - 1, s_beta, (depth - 1) / 2, ply, in_check, context, evaluator);
                context.excluded[ply as usize] = Move::NULL;
                if context.search.is_stopping() {
                    return 0
                }
                if v < s_beta {
                    singular_ext = true;
                } else if s_beta >= beta {
                    // Multi-cut: several moves beat beta
                    return s_beta
                }
            }
        }
    }

    // Generate moves
    let mut move_list = MoveList::new();
    pos.generate_moves_into(&mut move_list);
    move_list.score(pos, context, tt_move, ply);

    // Main move loop
    let mut moves_searched: i32 = 0;
    let fp_margin = FP_MARGIN.get();
    let lmp_base = LMP_BASE.get();
    let lmp_limit = {
        let l = lmp_base + (depth as i32) * (depth as i32);
        if !improving { l / 2 + 1 } else { l }
    };
    let can_prune_quiets = !is_pv && !in_check && alpha.abs() < MATE_BOUND;
    let lmr_hist_div = LMR_HIST_DIV.get();
    let mut quiets_tried: heapless::Vec<Move, 64> = heapless::Vec::new();
    let mut captures_tried: heapless::Vec<Move, 64> = heapless::Vec::new();
    let see_prune_depth = SEE_PRUNE_DEPTH.get();
    while let Some(moove) = move_list.pop_best() {
        if moove == excluded {
            continue
        }
        let is_quiet = !moove.is_capture() && !moove.is_promotion() && !moove.is_enpassant();
        if can_prune_quiets && is_quiet && moves_searched > 0 {
            // Futility pruning
            if fp_margin > 0 && depth as i32 <= FP_MAX_DEPTH.get()
                && static_eval as i32 + fp_margin * depth as i32 <= alpha as i32 {
                continue
            }

            // Late move pruning
            if lmp_base > 0 && depth as i32 <= LMP_MAX_DEPTH.get()
                && moves_searched as i32 >= lmp_limit {
                continue
            }
        }

        // SEE pruning: skip moves that lose too much material at low depth
        if see_prune_depth > 0 && !is_pv && !in_check && moves_searched > 0
            && depth as i32 <= see_prune_depth && alpha.abs() < MATE_BOUND {
            let margin = if is_quiet { SEE_QUIET.get() } else { SEE_CAPTURE.get() };
            if !pos.see_ge(moove, -margin * depth as i32) {
                continue
            }
        }

        // The side to move's piece (read only for moves that are searched)
        let mover_idx = pos.piece_type_at(moove.src()).index(pos.active_color);
        let new_depth = depth - 1 + if moove == tt_move { singular_ext as u8 } else { 0 };
        context.move_stack[ply as usize] = (mover_idx * 64 + moove.dst() as usize) as u16;

        context.nnue_push(pos, moove, ply);
        let mut new_pos = *pos;
        new_pos.make_move(moove);
        context.search.tt.prefetch(new_pos.zobrist_hash);
        let caused_check = new_pos.is_in_check();
        context.history.push(new_pos.zobrist_hash);

        let mut score;
        if moves_searched == 0 {
            // Full search in left-most node
            score = -negamax::<IS_MASTER, E>(&new_pos, -beta, -alpha, new_depth, ply + 1, caused_check, context, evaluator);
        } else {
            // Late move reductions
            // Determine if LMR should be used
            let can_lmr = !is_pv
                && depth >= 3
                && !moove.is_capture()
                && !moove.is_promotion()
                && !in_check 
                && !caused_check 
                && moves_searched >= LMR_MIN_MOVES.get();

            if can_lmr {
                // Reduced null window search
                let reduction = if moves_searched >= LMR_MOVES2.get() { 2 } else { 1 };
                // Good history: reduce less, bad history: reduce more
                let reduction = if lmr_hist_div > 0 {
                    // (only here: most moves never get this far, and nothing changed the histories since scoring)
                    let quiet_hist = if is_quiet { context.quiet_score(mover_idx, moove.src() as usize, moove.dst() as usize, ply) } else { 0 };
                    (reduction as i32 - (quiet_hist / lmr_hist_div).clamp(-2, 2)).max(1) as u8
                } else { reduction };
                let reduction = reduction.min(new_depth);

                score = -negamax::<IS_MASTER, E>(&new_pos, -alpha - 1, -alpha, new_depth - reduction, ply + 1, caused_check, context, evaluator);

                if score > alpha {
                    // Full null window search on failure
                    score = -negamax::<IS_MASTER, E>(&new_pos, -alpha - 1, -alpha, new_depth, ply + 1, caused_check, context, evaluator);

                    if score > alpha && score < beta {
                        // Full search on failure (only differs from the null window in PV nodes)
                        score = -negamax::<IS_MASTER, E>(&new_pos, -beta, -alpha, new_depth, ply + 1, caused_check, context, evaluator);
                    }
                }
            } else {
                // Full null window search
                score = -negamax::<IS_MASTER, E>(&new_pos, -alpha - 1, -alpha, new_depth, ply + 1, caused_check, context, evaluator);

                if score > alpha && score < beta {
                    // Full search on failure (only differs from the null window in PV nodes)
                    score = -negamax::<IS_MASTER, E>(&new_pos, -beta, -alpha, new_depth, ply + 1, caused_check, context, evaluator);
                }
            }
        }

        context.history.pop();
        moves_searched += 1;
        if is_quiet && score <= alpha {
            let _ = quiets_tried.push(moove);
        }
        if !is_quiet && score <= alpha {
            let _ = captures_tried.push(moove);
        }

        // Don't let a cancelled search pollute the TT or PV
        if context.search.is_stopping() {
            return 0
        }

        // Alpha cutoff
        if score > alpha {
            tt_move = moove;

            // Insert PV node
            context.pv_table.insert_pv_node(moove, ply);
            if ply == 0 {
                context.root_score = score;
            }

            // Beta cutoff
            if score >= beta {
                // Histories: reward the cutoff move, penalise the moves tried before it
                let bonus = hist_bonus(depth);
                if is_quiet {
                    context.insert_killer_move(moove, ply);
                    context.update_quiet(mover_idx, moove.src() as usize, moove.dst() as usize, ply, bonus);
                    for &q in quiets_tried.iter() {
                        let (c, p) = pos.piece_at(q.src());
                        context.update_quiet(p.index(c), q.src() as usize, q.dst() as usize, ply, -bonus);
                    }
                } else if !moove.is_promotion() || moove.is_capture() {
                    let victim = if moove.is_enpassant() { PieceType::Pawn } else { pos.piece_type_at(moove.dst()) };
                    context.update_capture(mover_idx, moove.dst() as usize, victim as usize, bonus);
                }
                for &c in captures_tried.iter() {
                    let (cc, cp) = pos.piece_at(c.src());
                    let victim = if c.is_enpassant() { PieceType::Pawn } else { pos.piece_type_at(c.dst()) };
                    if victim != PieceType::Empty {
                        context.update_capture(cp.index(cc), c.dst() as usize, victim as usize, -bonus);
                    }
                }

                // Record lower bound score in TT
                if excluded == Move::NULL {
                    context.search.tt.record(pos.zobrist_hash, tt_move, depth, beta, HashFlag::LowerBound, ply, context.tt_age);
                    // Correction history: a quiet cutoff above the static eval
                    if !in_check && is_quiet && beta > corr_eval && beta.abs() < MATE_BOUND {
                        context.update_corr(pos, depth, beta as i32 - corr_eval as i32);
                    }
                }
                
                // Return early
                return beta;
            }

            // We now have an exact score to store in TT, as it is a PV node
            hash_flag = HashFlag::Exact;

            // Update alpha
            alpha = score;
        }
    }

    // Detect mate or stalemate if there are no legal moves
    if moves_searched == 0 {
        if excluded != Move::NULL {
            // Only the excluded move was legal (or everything else was pruned)
            return alpha
        }
        if in_check {
            alpha = -MATE_VALUE + ply as i16;
        }
        else {
            alpha = 0;
        }
    }
    
    // Record upper bound/exact score in TT depending on if we have a PV node
    if excluded == Move::NULL {
        context.search.tt.record(pos.zobrist_hash, tt_move, depth, alpha, hash_flag, ply, context.tt_age);
        // Correction history: exact scores, and upper bounds below the static eval
        if !in_check && moves_searched > 0 && alpha.abs() < MATE_BOUND && match hash_flag {
            HashFlag::Exact => !tt_move.is_capture() && !tt_move.is_promotion(),
            _ => alpha < corr_eval,
        } {
            context.update_corr(pos, depth, alpha as i32 - corr_eval as i32);
        }
    }

    alpha
}
#[cfg(test)]
mod tests {
    use super::*;

    /// A node at the maximum ply must return instead of indexing past the per-ply tables
    /// (this panicked the search thread in a long check sequence and lost a game on time)
    #[test]
    fn negamax_at_max_ply_does_not_panic() {
        let search = Search::new(Settings { threads: 1, transposition_table_mb: 1, ..Default::default() });
        let pos = Position::from_fen("3R4/k1K5/2P5/P7/8/8/8/7r w - - 1 72").unwrap();
        let mut context = SearchContext::new(search, SearchArgs::new_simple_depth(4), pos, Instant::now(), false);
        for ply in [MAX_DEPTH - 2, MAX_DEPTH - 1, MAX_DEPTH] {
            negamax::<true, ConstantEvaluator>(&pos, -INFINITY, INFINITY, 3, ply, pos.is_in_check(), &mut context, &CONST_EVALUATOR);
        }
    }
}
