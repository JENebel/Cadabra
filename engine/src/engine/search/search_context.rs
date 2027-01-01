use std::time::Instant;

use super::*;

pub const EVAL_NONE: i16 = i16::MIN;
/// Entries in the per-thread static eval cache (8 bytes each)
const EVAL_CACHE_SIZE: usize = 1 << 16;
/// Empty move stack slot (root, or after a null move)
pub const STACK_NONE: u16 = u16::MAX;
/// Entries in the per-thread pawn hash table
const PAWN_CACHE_SIZE: usize = 1 << 14;
/// Entries per side to move in each correction history table
const CORR_SIZE: usize = 1 << 14;
/// Correction history entries are eval differences scaled by CORR_GRAIN, within +-CORR_MAX
const CORR_GRAIN: i32 = 256;
const CORR_MAX: i32 = CORR_GRAIN * 32;
/// History values stay within +-HIST_MAX (gravity update)
pub const HIST_MAX: i32 = 16384;

#[inline(always)]
fn gravity(h: &mut i16, bonus: i32) {
    let v = *h as i32;
    *h = (v + bonus - v * bonus.abs() / HIST_MAX) as i16;
}

#[inline(always)]
pub(crate) fn from_to_index(piece: usize, from: usize, to: usize) -> usize {
    ((piece >= 6) as usize * 64 + from) * 64 + to
}

#[inline(always)]
pub(crate) fn cont_index(prev: u16, piece: usize, to: usize) -> usize {
    (prev as usize * 12 + piece) * 64 + to
}

/// Pawn hash entry: the exact pawn bitboards and their pawn-only score
#[derive(Clone, Copy, Default)]
pub struct PawnEntry {
    pub white: u64,
    pub black: u64,
    pub info: PawnInfo,
}

/// Per-thread tables kept between searches of a game: histories and the eval caches
pub struct ThreadTables {
    pub quiet_hist: [[i16; 64]; 12],
    pub cont_hist: Vec<i16>,
    pub cap_hist: Vec<i16>,
    pub from_to_hist: Vec<i16>,
    pub eval_cache: Vec<u64>,
    pub pawn_cache: Vec<PawnEntry>,
    pub corr_pawn: Vec<i16>,
    /// The network's accumulator stack and refresh cache (about 330 KB: allocating and clearing
    /// it for every search cost time and cache; reused only with the same network)
    pub nnue: Option<Box<NnueState>>,
}

#[derive(Clone)]
pub struct SearchContext {
    pub search: Search,
    pub search_meta: SearchArgs,
    pub pos: Position,
    pub history: RepetitionTable,
    pub tt_age: u8,
    pub pv_table: PVTable,
    pub killer_moves: [[Option<Move>; MAX_DEPTH as usize]; KILLER_MOVE_COUNT],
    /// Static eval per ply (EVAL_NONE when in check), for the improving heuristic
    pub eval_stack: [i16; MAX_DEPTH as usize + 1],
    /// Butterfly history [piece][to] with gravity updates
    pub quiet_hist: [[i16; 64]; 12],
    /// Continuation history [prev piece*64 + prev to][piece][to], flattened
    pub cont_hist: Vec<i16>,
    /// Capture history [attacker][to][victim], flattened
    pub cap_hist: Vec<i16>,
    /// Quiet history [color][from][to], flattened
    pub from_to_hist: Vec<i16>,
    /// Moved piece*64 + to per ply, for continuation history
    pub move_stack: [u16; MAX_DEPTH as usize + 1],
    /// Static eval cache: (hash & !0xFFFF) | eval as u16, indexed by the low hash bits
    pub eval_cache: Vec<u64>,
    /// Pawn hash table (an empty entry is the pawnless position, whose pawn score is 0)
    pub pawn_cache: Vec<PawnEntry>,
    /// Correction history: static eval correction [side to move][pawn structure key]
    pub corr_pawn: Vec<i16>,
    /// Accumulator stack of the neural network evaluation (None: handcrafted evaluation)
    pub nnue: Option<Box<NnueState>>,
    /// Move excluded at a ply during a singular extension verification search
    pub excluded: [Move; MAX_DEPTH as usize + 1],
    pub start_time: Instant,
    pub is_printing: bool,

    pub nodes: u128,
    pub tt_hits : u128,
    /// Depth of the current iterative deepening iteration
    pub root_depth: u8,
    /// Deepest ply reached in the current iteration (main thread), for the seldepth in info lines
    pub seldepth: u8,
    /// Index of this search thread; helpers publish their node count under it
    pub thread_id: u8,
    /// Node count at which a helper thread next publishes its count
    pub next_publish: u128,
    /// Score of the latest best root move (set when a root move raises alpha)
    pub root_score: i16,
}

impl SearchContext {
    /// Static evaluation through the per-thread cache, scaled towards 0 as the 50-move counter rises
    /// (eval * (FiftyScale - half moves) / FiftyScale), so the search prefers making progress
    #[inline(always)]
    pub fn evaluate(&mut self, pos: &Position, ply: u8, evaluator: impl Evaluator) -> i16 {
        let raw = Self::endgame_scale(pos, self.evaluate_raw(pos, ply, evaluator));
        let s = FIFTY_SCALE.get();
        if s > 0 && pos.half_moves > 0 {
            (raw as i32 * (s - pos.half_moves as i32).max(0) / s) as i16
        } else {
            raw
        }
    }

    /// Scale down evaluations of endgames that are hard to win: pure opposite-coloured bishops
    /// (OcbScale%), and a stronger side without pawns that is at most a minor piece up (NoPawnScale%)
    #[inline(always)]
    fn endgame_scale(pos: &Position, eval: i16) -> i16 {
        use Color::*;
        use PieceType::*;
        let n = |c, p| pos.bb(c, p).pop_count() as i32;
        let (nw, nb) = (n(White, Knight) + n(White, Rook) + n(White, Queen), n(Black, Knight) + n(Black, Rook) + n(Black, Queen));
        let (bw, bb) = (n(White, Bishop), n(Black, Bishop));
        // Opposite-coloured bishops and pawns only
        if nw == 0 && nb == 0 && bw == 1 && bb == 1 {
            const DARK: u64 = 0xAA55_AA55_AA55_AA55;
            if (pos.bb(White, Bishop).0 & DARK == 0) != (pos.bb(Black, Bishop).0 & DARK == 0) {
                return (eval as i32 * OCB_SCALE.get() / 100) as i16
            }
        }
        // The stronger side (by eval) has no pawns and at most a minor piece more material
        let us = pos.active_color;
        let strong = if eval > 0 { us } else { us.opposite() };
        if eval != 0 && pos.bb(strong, Pawn).0 == 0 {
            let mat = |c| 3 * (n(c, Knight) + n(c, Bishop)) + 5 * n(c, Rook) + 9 * n(c, Queen);
            if mat(strong) - mat(strong.opposite()) <= 3 {
                return (eval as i32 * NO_PAWN_SCALE.get() / 100) as i16
            }
        }
        eval
    }

    /// Static evaluation through the per-thread cache (the cache key is the hash, so unscaled)
    #[inline(always)]
    fn evaluate_raw(&mut self, pos: &Position, ply: u8, evaluator: impl Evaluator) -> i16 {
        let hash = pos.zobrist_hash;
        let slot = &mut self.eval_cache[hash as usize & (EVAL_CACHE_SIZE - 1)];
        let key = hash & !0xFFFF;
        if *slot != 0 && *slot & !0xFFFF == key {
            return *slot as u16 as i16
        }
        if let Some(nnue) = &mut self.nnue {
            let eval = nnue.evaluate(ply as usize, pos).clamp(-(MATE_BOUND - 1), MATE_BOUND - 1);
            *slot = key | eval as u16 as u64;
            return eval
        }
        let white = pos.bb(Color::White, PieceType::Pawn).0;
        let black = pos.bb(Color::Black, PieceType::Pawn).0;
        let index = ((white ^ black.rotate_left(32)).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> (64 - 14)) as usize;
        let entry = &mut self.pawn_cache[index & (PAWN_CACHE_SIZE - 1)];
        let pawns = if entry.white == white && entry.black == black {
            entry.info
        } else {
            let info = pos.pawn_eval(&evaluator);
            *entry = PawnEntry { white, black, info };
            info
        };
        let eval = pos.evaluate_with_pawns(evaluator, &pawns);
        self.eval_cache[hash as usize & (EVAL_CACHE_SIZE - 1)] = key | eval as u16 as u64;
        eval
    }

    /// Before searching a move from `pos` at `ply`: record it for the network's accumulators
    #[inline(always)]
    pub fn nnue_push(&mut self, pos: &Position, m: Move, ply: u8) {
        if let Some(nnue) = &mut self.nnue {
            nnue.push(ply as usize + 1, pos, m)
        }
    }

    #[inline(always)]
    pub fn nnue_push_null(&mut self, ply: u8) {
        if let Some(nnue) = &mut self.nnue {
            nnue.push_null(ply as usize + 1)
        }
    }

    /// Index into the correction history table for this position (side to move included)
    #[inline(always)]
    fn corr_index(pos: &Position) -> usize {
        let white = pos.bb(Color::White, PieceType::Pawn).0;
        let black = pos.bb(Color::Black, PieceType::Pawn).0;
        let pawn = ((white ^ black.rotate_left(32)).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> (64 - 14)) as usize;
        pos.active_color as usize * CORR_SIZE + pawn
    }

    /// Static eval plus the correction history for the pawn structure
    #[inline(always)]
    pub fn corrected_eval(&mut self, pos: &Position, ply: u8, evaluator: impl Evaluator) -> i16 {
        let raw = self.evaluate(pos, ply, evaluator);
        let c = self.corr_pawn[Self::corr_index(pos)] as i32;
        (raw as i32 + c / CORR_GRAIN).clamp(-(MATE_BOUND as i32) + 1, MATE_BOUND as i32 - 1) as i16
    }

    /// Move the correction towards (search score - static eval), weighted by depth
    pub fn update_corr(&mut self, pos: &Position, depth: u8, diff: i32) {
        let target = (diff * CORR_GRAIN).clamp(-CORR_MAX, CORR_MAX);
        let w = (depth as i32 + 1).min(16);
        let e = &mut self.corr_pawn[Self::corr_index(pos)];
        *e = ((*e as i32 * (256 - w) + target * w) / 256).clamp(-CORR_MAX, CORR_MAX) as i16;
    }

    pub fn new(search: Search, search_meta: SearchArgs, pos: Position, start_time: Instant, is_printing: bool) -> Self {
        Self::with_tables(search, search_meta, pos, start_time, is_printing, None)
    }

    /// A context that takes over the tables of an earlier search on this thread (if any) instead
    /// of allocating new ones
    pub fn with_tables(search: Search, search_meta: SearchArgs, pos: Position, start_time: Instant, is_printing: bool, saved: Option<ThreadTables>) -> Self {
        let t = saved.unwrap_or_else(|| ThreadTables {
            quiet_hist: [[0; 64]; 12],
            cont_hist: vec![0; 12 * 64 * 12 * 64],
            cap_hist: vec![0; 12 * 64 * 6],
            from_to_hist: vec![0; 2 * 64 * 64],
            eval_cache: vec![0; EVAL_CACHE_SIZE],
            pawn_cache: vec![PawnEntry::default(); PAWN_CACHE_SIZE],
            corr_pawn: vec![0; 2 * CORR_SIZE],
            nnue: None,
        });
        let tt_generation = *search.generation.lock().unwrap();
        let mut history = RepetitionTable::new();
        history.push(pos.zobrist_hash);
        Self {
            history,
            search,
            search_meta,
            pos,
            tt_age: tt_generation,
            pv_table: PVTable::new(),
            killer_moves: [[None; MAX_DEPTH as usize]; KILLER_MOVE_COUNT],
            eval_stack: [EVAL_NONE; MAX_DEPTH as usize + 1],
            quiet_hist: t.quiet_hist,
            cont_hist: t.cont_hist,
            cap_hist: t.cap_hist,
            from_to_hist: t.from_to_hist,
            move_stack: [STACK_NONE; MAX_DEPTH as usize + 1],
            excluded: [Move::NULL; MAX_DEPTH as usize + 1],
            eval_cache: t.eval_cache,
            pawn_cache: t.pawn_cache,
            corr_pawn: t.corr_pawn,
            nnue: current_network().map(|net| {
                // The refresh cache may hold other positions: refreshing from it gives exactly the
                // accumulators of a new state (integer sums)
                let mut state = match t.nnue {
                    Some(state) if state.uses(&net) => state,
                    _ => Box::new(NnueState::new(net)),
                };
                state.refresh(0, &pos);
                state
            }),
            start_time,
            is_printing,
            nodes: 0,
            tt_hits: 0,
            root_depth: 0,
            seldepth: 0,
            thread_id: 0,
            next_publish: NODE_PUBLISH_INTERVAL,
            root_score: 0,
        }
    }

    /// Hand the tables back so the next search on this thread can reuse them
    pub fn take_tables(&mut self) -> ThreadTables {
        ThreadTables {
            quiet_hist: self.quiet_hist,
            cont_hist: std::mem::take(&mut self.cont_hist),
            cap_hist: std::mem::take(&mut self.cap_hist),
            from_to_hist: std::mem::take(&mut self.from_to_hist),
            eval_cache: std::mem::take(&mut self.eval_cache),
            pawn_cache: std::mem::take(&mut self.pawn_cache),
            corr_pawn: std::mem::take(&mut self.corr_pawn),
            nnue: self.nnue.take(),
        }
    }

    /// Returns true if the search should continue, as well as mark as stopping if the time is up
    pub fn exceeded_time_target(&self) -> bool {
        self.elapsed_ms() > self.search_meta.time_target
    }

    /// Time counted against the budget: 0 while pondering, else time since start, or since the
    /// ponderhit plus TmPonderCredit% of the pondering time (at most the soft target), so a search
    /// that is already deep after a ponderhit can answer sooner
    #[inline(always)]
    pub fn elapsed_ms(&self) -> u128 {
        if self.search.is_pondering() {
            return 0
        }
        let since_start = self.start_time.elapsed().as_millis();
        let hit = self.search.ponderhit_ms();
        if hit == 0 {
            return since_start
        }
        let credit = (hit * TM_PONDER_CREDIT.get() as u128 / 100).min(self.search_meta.soft_target);
        since_start.saturating_sub(hit) + credit
    }

    pub fn insert_killer_move(&mut self, moove: Move, ply: u8) {
        // Don't fill both slots with the same move
        if self.killer_moves[0][ply as usize] == Some(moove) {
            return
        }
        for i in (1..KILLER_MOVE_COUNT).rev() {
            self.killer_moves[i][ply as usize] = self.killer_moves[i - 1][ply as usize];
        }

        self.killer_moves[0][ply as usize] = Some(moove);
    }

    /// Combined quiet history: butterfly + from-to + continuation from 1 and 2 plies back
    #[inline(always)]
    pub fn quiet_score(&self, piece: usize, from: usize, to: usize, ply: u8) -> i32 {
        let mut h = self.quiet_hist[piece][to] as i32 + self.from_to_hist[from_to_index(piece, from, to)] as i32;
        for back in [1, 2] {
            if ply >= back {
                let prev = self.move_stack[(ply - back) as usize];
                if prev != STACK_NONE {
                    h += self.cont_hist[cont_index(prev, piece, to)] as i32;
                }
            }
        }
        h
    }

    pub fn update_quiet(&mut self, piece: usize, from: usize, to: usize, ply: u8, bonus: i32) {
        gravity(&mut self.quiet_hist[piece][to], bonus);
        gravity(&mut self.from_to_hist[from_to_index(piece, from, to)], bonus);
        for back in [1, 2] {
            if ply >= back {
                let prev = self.move_stack[(ply - back) as usize];
                if prev != STACK_NONE {
                    gravity(&mut self.cont_hist[cont_index(prev, piece, to)], bonus);
                }
            }
        }
    }

    #[inline(always)]
    pub fn capture_score(&self, attacker: usize, to: usize, victim: usize) -> i32 {
        self.cap_hist[(attacker * 64 + to) * 6 + victim] as i32
    }

    pub fn update_capture(&mut self, attacker: usize, to: usize, victim: usize, bonus: i32) {
        gravity(&mut self.cap_hist[(attacker * 64 + to) * 6 + victim], bonus);
    }
}

/// History bonus for a cutoff at this depth
#[inline(always)]
pub fn hist_bonus(depth: u8) -> i32 {
    (HIST_BONUS_MUL.get() * depth as i32).min(HIST_BONUS_MAX.get())
}
