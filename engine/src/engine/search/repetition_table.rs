use super::*;

/// History of zobrist hashes, one per position reached (including the current one, which is last).
/// Lives outside `Position` so that copying a position in make_move stays cheap.
#[derive(Clone)]
pub struct RepetitionTable {
    hashes: Vec<u64>,
}

impl RepetitionTable {
    pub fn new() -> Self {
        Self { hashes: Vec::with_capacity(1024) }
    }

    #[inline(always)]
    pub fn push(&mut self, hash: u64) {
        self.hashes.push(hash);
    }

    #[inline(always)]
    pub fn pop(&mut self) {
        self.hashes.pop();
    }

    pub fn clear(&mut self) {
        self.hashes.clear();
    }

    /// True if the current (last pushed) position has occurred at least `required` times,
    /// looking back only as far as the last irreversible move (given by `half_moves`).
    #[inline(always)]
    pub fn is_repetition(&self, half_moves: u8, required: usize) -> bool {
        // A repetition needs at least 4 half moves since the last irreversible move
        if half_moves < 4 || self.hashes.is_empty() {
            return false
        }

        let len = self.hashes.len();
        let current = self.hashes[len - 1];
        let window = (half_moves as usize).min(len - 1);

        // Only positions with the same side to move can match, so step by 2
        let mut count = 1;
        let mut i = 4;
        while i <= window {
            if self.hashes[len - 1 - i] == current {
                count += 1;
                if count >= required {
                    return true
                }
            }
            i += 2;
        }

        false
    }
}

/// A position together with the history of positions that led to it.
#[derive(Clone)]
pub struct Game {
    pub pos: Position,
    pub history: RepetitionTable,
}

impl Game {
    pub fn new(pos: Position) -> Self {
        let mut history = RepetitionTable::new();
        history.push(pos.zobrist_hash);
        Self { pos, history }
    }

    pub fn start_pos() -> Self {
        Self::new(Position::start_pos())
    }

    pub fn from_fen(fen: &str) -> Result<Self, String> {
        Ok(Self::new(Position::from_fen(fen)?))
    }

    pub fn make_move(&mut self, moove: Move) {
        self.pos.make_move(moove);
        self.history.push(self.pos.zobrist_hash);
    }

    pub fn make_uci_move(&mut self, moove: &str) -> Result<(), String> {
        self.pos.make_uci_move(moove)?;
        self.history.push(self.pos.zobrist_hash);
        Ok(())
    }

    pub fn is_in_3_fold_rep(&self) -> bool {
        self.history.is_repetition(self.pos.half_moves, 3)
    }
}
