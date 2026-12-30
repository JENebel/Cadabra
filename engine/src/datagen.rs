//! Self-play training data for the neural network evaluation.
//!
//! `cadabra datagen <out file> <games> [threads] [nodes] [seed]` plays games of Cadabra against
//! itself from random openings at a fixed node count per move, and appends one 32-byte
//! [`PackedPosition`] per recorded position to the output file: the board, the side to move, the
//! search score (white's view) and the game result.
//!
//! Recorded positions are quiet-ish: not in check, the best move is not a capture or promotion, and
//! the score is not a mate or tablebase score. Games end by the rules, or by adjudication: a
//! decisive score (|score| >= 2000 for 4 plies in a row), a dead draw (|score| <= 10 for 12 plies
//! after ply 80), or the ply limit.
//!
//! With Syzygy tables (`--syzygy`) the searches use them, and the results come from the tables:
//! a recorded position in the tables gets its own tablebase result, the positions before get the
//! result of the game's first position in the tables (played on, the game could still be spoiled
//! by a mistake). With `--tb-end` as well, the game ends at that first position instead; that saves
//! about 6% of the time but loses the positions with 5 pieces or fewer (about 10% of them).

use std::{fs::OpenOptions, io::{BufWriter, Write}, sync::{atomic::{AtomicU64, Ordering::Relaxed}, Arc, Mutex}, thread, time::Instant};

use crate::engine::*;

/// One training position (32 bytes, little endian on disk)
#[derive(Clone, Copy, Default, PartialEq, Debug)]
#[repr(C)]
pub struct PackedPosition {
    /// Occupied squares (bit i = square i, square 0 = a8)
    pub occupancy: u64,
    /// Piece index (0-5 white pawn..king, 6-11 black) per occupied square, in square order,
    /// two per byte (low nibble first)
    pub pieces: [u8; 16],
    /// Score from white's view in centipawns (search score)
    pub score: i16,
    /// 0 = white to move, 1 = black to move
    pub stm: u8,
    /// Game result from white's view: 0 = loss, 1 = draw, 2 = win
    pub result: u8,
    pub _pad: [u8; 4],
}

impl PackedPosition {
    pub const SIZE: usize = 32;

    pub fn pack(pos: &Position, score_white: i16, result: u8) -> Self {
        let mut p = Self { score: score_white, stm: pos.active_color as u8, result, ..Self::default() };
        let mut n = 0;
        for sq in 0..64u8 {
            let (color, piece) = pos.piece_at(sq);
            if piece == PieceType::Empty {
                continue
            }
            p.occupancy |= 1 << sq;
            p.pieces[n / 2] |= (piece.index(color) as u8) << (4 * (n % 2));
            n += 1;
        }
        p
    }

    /// (square, piece index) of every piece
    pub fn pieces(&self) -> impl Iterator<Item = (u8, u8)> + '_ {
        let mut occ = self.occupancy;
        let mut n = 0;
        std::iter::from_fn(move || {
            if occ == 0 {
                return None
            }
            let sq = occ.trailing_zeros() as u8;
            occ &= occ - 1;
            let piece = (self.pieces[n / 2] >> (4 * (n % 2))) & 0xF;
            n += 1;
            Some((sq, piece))
        })
    }

    pub fn to_bytes(&self) -> [u8; 32] {
        let mut b = [0u8; 32];
        b[0..8].copy_from_slice(&self.occupancy.to_le_bytes());
        b[8..24].copy_from_slice(&self.pieces);
        b[24..26].copy_from_slice(&self.score.to_le_bytes());
        b[26] = self.stm;
        b[27] = self.result;
        b
    }

    pub fn from_bytes(b: &[u8]) -> Self {
        Self {
            occupancy: u64::from_le_bytes(b[0..8].try_into().unwrap()),
            pieces: b[8..24].try_into().unwrap(),
            score: i16::from_le_bytes(b[24..26].try_into().unwrap()),
            stm: b[26],
            result: b[27],
            _pad: [0; 4],
        }
    }

    /// The position as a FEN (board and side to move only)
    pub fn fen(&self) -> String {
        let mut board = [None; 64];
        for (sq, piece) in self.pieces() {
            board[sq as usize] = Some(piece);
        }
        let mut fen = String::new();
        for rank in 0..8 {
            let mut empty = 0;
            for file in 0..8 {
                match board[rank * 8 + file] {
                    None => empty += 1,
                    Some(p) => {
                        if empty > 0 { fen.push_str(&empty.to_string()); empty = 0 }
                        let c = b"PNBRQK"[p as usize % 6] as char;
                        fen.push(if p < 6 { c } else { c.to_ascii_lowercase() });
                    }
                }
            }
            if empty > 0 { fen.push_str(&empty.to_string()) }
            if rank < 7 { fen.push('/') }
        }
        format!("{fen} {} - - 0 1", if self.stm == 0 { 'w' } else { 'b' })
    }
}

/// Small fast random number generator (splitmix64)
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// Searches and nodes searched (all threads), for the progress report
static SEARCHES: AtomicU64 = AtomicU64::new(0);
static NODES: AtomicU64 = AtomicU64::new(0);
/// Games that reached the tablebases
static TB_ENDS: AtomicU64 = AtomicU64::new(0);
/// Result byte of a recorded position whose result is the game's (set when the game is over)
const RESULT_FROM_GAME: u8 = 255;

const RANDOM_PLIES: usize = 8;
const MAX_OPENING_SCORE: i16 = 400;
const WIN_SCORE: i16 = 2000;
const WIN_PLIES: usize = 4;
const DRAW_SCORE: i16 = 10;
const DRAW_PLIES: usize = 12;
const DRAW_MIN_PLY: usize = 80;
const MAX_PLIES: usize = 400;

fn legal_moves(pos: &Position) -> Vec<Move> {
    pos.generate_moves().collect()
}

/// Searches with a node limit; returns (best move, score from the side to move's view).
/// Positions in the tables are searched without them, as without tables: their score is a
/// normal search score (a tablebase score would not be recorded), only their result comes from
/// the tables.
fn search_move(search: &Search, game: &Game, nodes: u128) -> Option<(Move, i16)> {
    let mut args = SearchArgs::new(None, false, false, None, None, None, Some(nodes), None, None).ok()?;
    args.tablebases = syzygy::largest() == 0 || game.pos.all_occupancies.pop_count() as u32 > syzygy::largest();
    let stats = search.start(game.clone(), args, false, CONST_EVALUATOR);
    SEARCHES.fetch_add(1, Relaxed);
    NODES.fetch_add(stats.nodes as u64, Relaxed);
    stats.best_move.map(|m| (m, stats.score))
}

/// Result (0/1/2, white's view) of a side-to-move tablebase result
fn tb_result(wdl: Wdl, white: bool) -> u8 {
    let stm = match wdl { Wdl::Win => 2, Wdl::Loss => 0, _ => 1 };
    if white { stm } else { 2 - stm }
}

/// Plays one game; returns its recorded positions and the game's result (0/1/2). Positions with
/// result RESULT_FROM_GAME take the game's result; the others have their own (tablebase) result.
fn play_game(search: &Search, rng: &mut Rng, nodes: u128, tb_end: bool) -> Option<(Vec<PackedPosition>, u8)> {
    search.tt.clear();
    search.clear_tables();

    // Random opening: RANDOM_PLIES or two more, an even number so both sides make the same
    // number of random (mostly bad) moves; then it must not be lost or decided
    let mut game = Game::start_pos();
    for _ in 0..RANDOM_PLIES + 2 * rng.below(2) {
        let moves = legal_moves(&game.pos);
        if moves.is_empty() {
            return None
        }
        game.make_move(moves[rng.below(moves.len())]);
    }
    if legal_moves(&game.pos).is_empty() {
        return None
    }
    let (_, score) = search_move(search, &game, nodes)?;
    if score.abs() > MAX_OPENING_SCORE {
        return None
    }

    let mut positions = Vec::new();
    let (mut win_run, mut loss_run, mut draw_run) = (0, 0, 0);
    let mut ply = 0;
    // The result of the game's first position in the tables
    let mut tb_entry: Option<u8> = None;
    let result = loop {
        let pos = game.pos;
        let white = pos.active_color == Color::White;
        if legal_moves(&pos).is_empty() {
            break if pos.is_in_check() { if white { 0 } else { 2 } } else { 1 }
        }
        if pos.half_moves >= 100 || game.is_in_3_fold_rep() || pos.is_insufficient_material() || ply >= MAX_PLIES {
            break 1
        }
        // The first position with few enough pieces for the tables comes right after a capture,
        // so the 50-move counter is 0 and their result is exact (cursed wins and blessed losses
        // are draws by the 50-move rule)
        if tb_entry.is_none() {
            if let Some(wdl) = syzygy::probe_wdl(&pos) {
                TB_ENDS.fetch_add(1, Relaxed);
                tb_entry = Some(tb_result(wdl, white));
                if tb_end {
                    break tb_entry.unwrap()
                }
            }
        }

        let (best, score) = search_move(search, &game, nodes)?;
        let score_white = if white { score } else { -score };

        // Adjudication by the search score (white's view). Tablebase scores don't count: a game
        // ended by them would never reach the tables' positions, and only drawn games would (the
        // tables' result is used anyway).
        let tb_score = (TB_WIN_BOUND..=MATE_BOUND).contains(&score.abs());
        if score_white >= WIN_SCORE && !tb_score { win_run += 1 } else { win_run = 0 }
        if score_white <= -WIN_SCORE && !tb_score { loss_run += 1 } else { loss_run = 0 }
        if ply >= DRAW_MIN_PLY && score.abs() <= DRAW_SCORE { draw_run += 1 } else { draw_run = 0 }
        if win_run >= WIN_PLIES { break 2 }
        if loss_run >= WIN_PLIES { break 0 }
        if draw_run >= DRAW_PLIES { break 1 }

        // (TB_WIN_BOUND < MATE_BOUND: neither mate nor tablebase scores are recorded)
        if !pos.is_in_check() && !best.is_capture() && !best.is_promotion() && score.abs() < TB_WIN_BOUND {
            // A position in the tables gets its own result (the counter ignored: the network can't see it)
            let result = match tb_entry.and(syzygy::probe_wdl_ignoring_50(&pos)) {
                Some(wdl) => tb_result(wdl, white),
                None => RESULT_FROM_GAME,
            };
            positions.push(PackedPosition::pack(&pos, score_white, result));
        }

        game.make_move(best);
        ply += 1;
    };

    Some((positions, tb_entry.unwrap_or(result)))
}

pub fn run_datagen(out: &str, games: u64, threads: usize, nodes: u128, seed: u64, tb_end: bool) {
    let file = OpenOptions::new().create(true).append(true).open(out).expect("cannot open output file");
    let writer = Arc::new(Mutex::new(BufWriter::new(file)));
    let started = Arc::new(AtomicU64::new(0));
    let finished = Arc::new(AtomicU64::new(0));
    let written = Arc::new(AtomicU64::new(0));
    let results = Arc::new([AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)]);
    let start = Instant::now();
    println!("datagen: {games} games, {threads} threads, {nodes} nodes per move, seed {seed}, output {out}");

    let handles: Vec<_> = (0..threads).map(|t| {
        let (writer, started, finished, written, results) = (writer.clone(), started.clone(), finished.clone(), written.clone(), results.clone());
        thread::spawn(move || {
            let search = Search::new(Settings { threads: 1, transposition_table_mb: 16, ..Default::default() });
            let mut rng = Rng(seed ^ (t as u64 + 1).wrapping_mul(0xD1B5_4A32_D192_ED03));
            while started.fetch_add(1, Relaxed) < games {
                // Retry until an opening gives a game
                let (mut positions, result) = loop {
                    if let Some(g) = play_game(&search, &mut rng, nodes, tb_end) {
                        break g
                    }
                };
                for p in positions.iter_mut().filter(|p| p.result == RESULT_FROM_GAME) {
                    p.result = result;
                }
                {
                    let mut w = writer.lock().unwrap();
                    for p in &positions {
                        w.write_all(&p.to_bytes()).unwrap();
                    }
                }
                results[result as usize].fetch_add(1, Relaxed);
                let total = written.fetch_add(positions.len() as u64, Relaxed) + positions.len() as u64;
                let done = finished.fetch_add(1, Relaxed) + 1;
                if done % 1000 == 0 || done == games {
                    let s = start.elapsed().as_secs_f64();
                    println!("{done} games, {total} positions, {:.0} positions/s, white +{} ={} -{}, {:.0} nodes/search, {} reached the tablebases, {:.0}s",
                        total as f64 / s, results[2].load(Relaxed), results[1].load(Relaxed), results[0].load(Relaxed),
                        NODES.load(Relaxed) as f64 / SEARCHES.load(Relaxed).max(1) as f64, TB_ENDS.load(Relaxed), s);
                }
            }
        })
    }).collect();
    for h in handles {
        h.join().unwrap();
    }
    writer.lock().unwrap().flush().unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_position_round_trip() {
        for fen in ["rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1",
                    "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R b KQkq - 0 1",
                    "8/8/4k3/8/2R5/8/3b4/4K3 w - - 0 60"] {
            let pos = Position::from_fen(fen).unwrap();
            let p = PackedPosition::pack(&pos, -123, 2);
            let q = PackedPosition::from_bytes(&p.to_bytes());
            assert_eq!(p, q);
            assert_eq!(q.fen().split(' ').take(2).collect::<Vec<_>>(), fen.split(' ').take(2).collect::<Vec<_>>());
            assert_eq!((q.score, q.result), (-123, 2));
        }
    }
}
