use std::{ops::Add, iter::Sum};

use crate::engine::moove::Move;

// Result statistics of a search
pub struct SearchStats {
    pub nodes: u128,
    pub tt_hits: u128,
    pub time: u128, // millis
    pub best_move: Option<Move>,
    /// Expected reply (second move of the PV)
    pub ponder_move: Option<Move>,
    /// Score of the last completed iteration, from the side to move's view (0 if none)
    pub score: i16,
}

impl Add<Self> for SearchStats {
    type Output = Self;

    fn add(self, rhs: Self) -> Self::Output {
        Self {
            nodes: self.nodes + rhs.nodes,
            tt_hits: self.tt_hits + rhs.tt_hits,
            time: self.time.max(rhs.time),
            // Which thread's move to play is decided by the caller
            best_move: self.best_move.or(rhs.best_move),
            ponder_move: self.ponder_move.or(rhs.ponder_move),
            score: self.score,
        }
    }
}

impl Sum for SearchStats {
    fn sum<I: Iterator<Item = Self>>(iter: I) -> Self {
        iter.into_iter().reduce(|acc, res| acc + res).unwrap()
    }
}