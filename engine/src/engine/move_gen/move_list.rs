use std::mem::MaybeUninit;

use super::*;

/// Upper bound on legal moves in a chess position (the known maximum is 218)
const CAPACITY: usize = 256;

/// Legal moves with ordering scores, as two separate arrays (moves, scores) so that the search
/// for the best score is a tight, vectorisable scan over u16s. Nothing is initialised until it
/// is written: a node only pays for the moves it generates.
pub struct MoveList {
    moves: [MaybeUninit<Move>; CAPACITY],
    scores: [MaybeUninit<u16>; CAPACITY],
    len: usize,
}

impl MoveList {
    #[inline(always)]
    pub fn new() -> Self {
        Self {
            moves: [const { MaybeUninit::uninit() }; CAPACITY],
            scores: [const { MaybeUninit::uninit() }; CAPACITY],
            len: 0,
        }
    }

    #[inline(always)]
    pub fn push(&mut self, moov: Move) {
        debug_assert!(self.len < CAPACITY);
        unsafe { self.moves.get_unchecked_mut(self.len).write(moov) };
        self.len += 1;
    }

    #[inline(always)]
    pub fn pop(&mut self) -> Option<Move> {
        if self.len == 0 {
            return None
        }
        self.len -= 1;
        Some(unsafe { self.moves.get_unchecked(self.len).assume_init() })
    }

    /// Removes and returns the move with the highest score (the first one on ties).
    /// Only valid after `score`.
    #[inline(always)]
    pub fn pop_best(&mut self) -> Option<Move> {
        self.pop_best_scored().map(|(m, _)| m)
    }

    /// `pop_best`, also returning the move's ordering score
    #[inline(always)]
    pub fn pop_best_scored(&mut self) -> Option<(Move, u16)> {
        let len = self.len;
        if len == 0 {
            return None
        }

        // Single pass (a vectorised max + position scan was slower on typical list lengths).
        // Safety: score() initialised scores[..len]
        let scores = unsafe { std::slice::from_raw_parts(self.scores.as_ptr() as *const u16, len) };
        let mut best = 0;
        let mut best_score = scores[0];
        for i in 1..len {
            let s = unsafe { *scores.get_unchecked(i) };
            if s > best_score {
                best_score = s;
                best = i;
            }
        }

        // swap_remove: the last entry takes the best one's place
        unsafe {
            let m = self.moves.get_unchecked(best).assume_init();
            let last = len - 1;
            *self.moves.get_unchecked_mut(best) = *self.moves.get_unchecked(last);
            *self.scores.get_unchecked_mut(best) = *self.scores.get_unchecked(last);
            self.len = last;
            Some((m, best_score))
        }
    }

    /// Keep only captures (incl. en passant)
    pub fn retain_captures(mut self) -> Self {
        let mut kept = 0;
        for i in 0..self.len {
            let m = unsafe { self.moves.get_unchecked(i).assume_init() };
            if m.is_capture() || m.is_enpassant() {
                self.moves[kept].write(m);
                kept += 1;
            }
        }
        self.len = kept;
        self
    }

    #[inline(always)]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Score every move for ordering (pop_best then picks the highest)
    pub fn score(&mut self, pos: &Position, context: &mut SearchContext, tt_move: Move, ply: u8) {
        let node = NodeScorer::new(context, ply);
        for i in 0..self.len {
            unsafe {
                let m = self.moves.get_unchecked(i).assume_init();
                self.scores.get_unchecked_mut(i).write(m.score_move(pos, context, &node, tt_move));
            }
        }
    }
}

impl Iterator for MoveList {
    type Item = Move;

    #[inline(always)]
    fn next(&mut self) -> Option<Self::Item> {
        self.pop()
    }
}
