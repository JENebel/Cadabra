//! Syzygy endgame tablebases, probed through Fathom (engine/fathom, MIT licence).
//! Native builds only: the WebAssembly build has no files to probe, and every probe there fails.
//!
//! Fathom numbers the squares from a1 = 0, Cadabra from a8 = 0: a vertical flip (square ^ 56,
//! bitboard byte swap) converts between them.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use super::*;
#[cfg(not(target_family = "wasm"))]
use crate::engine::{Color::*, PieceType::*};

/// Score of a tablebase win at the root (minus the ply of the position): below the mate scores,
/// above any evaluation
pub const TB_WIN_SCORE: i16 = 20000;
/// Scores above this (or below minus this) are tablebase wins (losses)
pub const TB_WIN_BOUND: i16 = TB_WIN_SCORE - MAX_DEPTH as i16;

/// Pieces (kings included) of the largest tables found; 0 = no tablebases
static LARGEST: AtomicU32 = AtomicU32::new(0);

/// Result for the side to move. A cursed win or blessed loss is a win or loss that the 50-move
/// rule turns into a draw.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Wdl {
    Loss,
    BlessedLoss,
    Draw,
    CursedWin,
    Win,
}

impl Wdl {
    #[cfg(not(target_family = "wasm"))]
    fn from_fathom(v: u32) -> Option<Self> {
        Some(match v {
            0 => Wdl::Loss,
            1 => Wdl::BlessedLoss,
            2 => Wdl::Draw,
            3 => Wdl::CursedWin,
            4 => Wdl::Win,
            _ => return None,
        })
    }

    /// Search score, from the side to move's view, of a position `ply` plies from the root.
    /// Cursed wins and blessed losses are draws under the 50-move rule, so they score 0.
    pub fn score(self, ply: u8) -> i16 {
        match self {
            Wdl::Win => TB_WIN_SCORE - ply as i16,
            Wdl::Loss => -TB_WIN_SCORE + ply as i16,
            _ => 0,
        }
    }

    /// The result under the 50-move rule: win, draw or loss
    pub fn name(self) -> &'static str {
        match self {
            Wdl::Win => "win",
            Wdl::Loss => "loss",
            _ => "draw",
        }
    }
}

#[cfg(not(target_family = "wasm"))]
mod ffi {
    use std::ffi::c_char;

    extern "C" {
        pub static TB_LARGEST: u32;
        pub fn tb_init(path: *const c_char) -> bool;
        pub fn tb_probe_wdl_impl(white: u64, black: u64, kings: u64, queens: u64, rooks: u64, bishops: u64,
                                 knights: u64, pawns: u64, ep: u32, turn: bool) -> u32;
        pub fn tb_probe_root_impl(white: u64, black: u64, kings: u64, queens: u64, rooks: u64, bishops: u64,
                                  knights: u64, pawns: u64, rule50: u32, ep: u32, turn: bool, results: *mut u32) -> u32;
    }
}

#[cfg(not(target_family = "wasm"))]
const RESULT_FAILED: u32 = 0xFFFF_FFFF;

/// Loads the tables in `path` (several folders separated by ':'). An empty path (or "<empty>")
/// turns the tablebases off. Returns the size of the largest tables found (0: none).
/// Not while a search runs.
pub fn init(path: &str) -> Result<u32, String> {
    let path = path.trim();
    if path.is_empty() || path == "<empty>" {
        LARGEST.store(0, Relaxed);
        return Ok(0)
    }
    #[cfg(not(target_family = "wasm"))]
    {
        let c_path = std::ffi::CString::new(path).map_err(|_| "SyzygyPath contains a zero byte".to_string())?;
        // SAFETY: tb_init only reads the path; no search is running, so no probe uses the tables meanwhile
        let largest = unsafe {
            if !ffi::tb_init(c_path.as_ptr()) {
                LARGEST.store(0, Relaxed);
                return Err(format!("Syzygy tables in '{path}' could not be loaded"))
            }
            std::ptr::read_volatile(&raw const ffi::TB_LARGEST)
        };
        LARGEST.store(largest, Relaxed);
        Ok(largest)
    }
    #[cfg(target_family = "wasm")]
    Err("No tablebases in the WebAssembly build".to_string())
}

/// Pieces of the largest tables loaded (0: none)
#[inline(always)]
pub fn largest() -> u32 {
    LARGEST.load(Relaxed)
}

/// Whether the position has few enough pieces and no castling rights for the tables
#[inline(always)]
fn in_tables(pos: &Position) -> bool {
    let n = pos.all_occupancies.pop_count() as u32;
    n <= largest() && pos.castling_ability.byte == 0
}

/// The position in Fathom's form: white, black, kings, queens, rooks, bishops, knights, pawns,
/// the en passant square (0: none) and the side to move (true: white)
#[cfg(not(target_family = "wasm"))]
#[inline(always)]
fn fathom_position(pos: &Position) -> ([u64; 8], u32, bool) {
    let flip = |b: u64| b.swap_bytes();
    let both = |p: PieceType| flip(pos.bb(White, p).0 | pos.bb(Black, p).0);
    (
        [flip(pos.color_bb(White).0), flip(pos.color_bb(Black).0),
         both(King), both(Queen), both(Rook), both(Bishop), both(Knight), both(Pawn)],
        pos.enpassant_sq().map_or(0, |sq| (sq ^ 56) as u32),
        pos.active_color.is_white(),
    )
}

/// WDL probe for the search: only right after a capture or pawn move (the 50-move counter at 0),
/// where the tables' result is exact. Thread safe.
#[inline]
pub fn probe_wdl(pos: &Position) -> Option<Wdl> {
    if pos.half_moves != 0 || !in_tables(pos) {
        return None
    }
    #[cfg(not(target_family = "wasm"))]
    {
        let (b, ep, turn) = fathom_position(pos);
        // SAFETY: the tables were loaded by init and stay loaded during a search
        let r = unsafe { ffi::tb_probe_wdl_impl(b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], ep, turn) };
        if r == RESULT_FAILED {
            return None
        }
        Wdl::from_fathom(r)
    }
    #[cfg(target_family = "wasm")]
    None
}

/// WDL probe that ignores the 50-move counter: the result with the counter at 0. Exact under
/// perfect play when the counter is 0, and right for training labels otherwise (the network
/// does not see the counter). Thread safe.
pub fn probe_wdl_ignoring_50(pos: &Position) -> Option<Wdl> {
    let mut p = *pos;
    p.half_moves = 0;
    probe_wdl(&p)
}

/// Root probe (DTZ): the move that keeps the best result under the 50-move rule, with that
/// result. Only from the thread that starts the search (Fathom's root probe is not thread safe).
/// None when the position is not in the tables or has no legal moves.
pub fn probe_root(pos: &Position) -> Option<(Move, Wdl)> {
    if !in_tables(pos) {
        return None
    }
    #[cfg(not(target_family = "wasm"))]
    {
        let (b, ep, turn) = fathom_position(pos);
        // SAFETY: as in probe_wdl; a null results pointer is allowed
        let r = unsafe {
            ffi::tb_probe_root_impl(b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
                                    pos.half_moves as u32, ep, turn, std::ptr::null_mut())
        };
        if r == RESULT_FAILED {
            return None
        }
        let wdl = Wdl::from_fathom(r & 0xF)?;
        let to = (((r >> 4) & 0x3F) as u8) ^ 56;
        let from = (((r >> 10) & 0x3F) as u8) ^ 56;
        let promotion = match (r >> 16) & 0x7 {
            1 => Some(Queen),
            2 => Some(Rook),
            3 => Some(Bishop),
            4 => Some(Knight),
            _ => None,
        };
        // Checkmate and stalemate come back without a move: they find nothing here
        let m = pos.generate_moves().find(|m| {
            m.src() == from && m.dst() == to && (if m.is_promotion() { Some(m.promotion()) } else { None }) == promotion
        })?;
        Some((m, wdl))
    }
    #[cfg(target_family = "wasm")]
    None
}
