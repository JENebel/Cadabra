use const_for::const_for;

use super::{Color, PieceType, Position, piece::index_to_piece};

macro_rules! generate_keys {
    ($count: expr, $seed: expr) =>  {
        {
            let count: usize = $count;
            let mut seed: u64 = $seed;
            let mut keys = [0; $count];
            const_for!(i in 0..count => {
                let res = rand_u64(seed);
                seed = res.1;
                keys[i] = res.0;
            });

            keys
        }
    };
}

/// Is 0 for index 0 so xor does nothing when there is no ep
const ENPASSANT_KEYS: [u64; 64] = {
    let mut keys = generate_keys!(64, 0b10111100100101101000101001111111);
    keys[0] = 0;
    keys
};
const PIECE_KEYS: [u64; 12 * 64] = generate_keys!(12 * 64, 0b10111000110000001011100000111000);
const CASTLING_KEYS: [u64; 16] = generate_keys!(16, 0b01001001011100011110101101011001);
const SIDE_KEY: u64 = rand_u64(0b11011111101100101101100000101101).0;

impl Position {
    #[inline(always)]
    pub fn apply_side_zobrist(&mut self) {
        self.zobrist_hash ^= SIDE_KEY
    }

    #[inline(always)]
    pub fn apply_piece_zobrist(&mut self, color: Color, piece_type: PieceType, square: u8) {
        debug_assert!(piece_type != PieceType::Empty && square < 64);
        self.zobrist_hash ^= unsafe { *PIECE_KEYS.get_unchecked(piece_type.index(color) * 64 + square as usize) }
    }

    #[inline(always)]
    pub fn apply_enpassant_zobrist(&mut self, square: u8) {
        debug_assert!(square < 64);
        self.zobrist_hash ^= unsafe { *ENPASSANT_KEYS.get_unchecked(square as usize) }
    }

    /// The castling byte only ever holds the 4 castling bits (< 16)
    #[inline(always)]
    pub fn apply_castling_zobrist(&mut self) {
        debug_assert!(self.castling_ability.byte < 16);
        self.zobrist_hash ^= unsafe { *CASTLING_KEYS.get_unchecked(self.castling_ability.byte as usize) };
    }

    /// Creates a zobrist hash from scratch for the current position
    pub fn generate_zobrist_hash(&mut self) {
        self.zobrist_hash = 0;

        for i in 0..12 {
            let (piece_type, color) = index_to_piece(i);
            for sq in self.bitboards[i] {
                self.apply_piece_zobrist(piece_type, color, sq);
            }
        }

        self.apply_castling_zobrist();
        
        if self.active_color.is_black() {
            self.apply_side_zobrist()
        }

        if let Some(enpassant_square) = self.enpassant_sq() {
            self.apply_enpassant_zobrist(enpassant_square);
        }
    }
}

/// splitmix64: returns (random value, next state). Keys must not be linearly related:
/// the previous xorshift generator made every key's high half a linear function of its low
/// half, so many different positions shared a hash.
const fn rand_u64(state: u64) -> (u64, u64) {
    let next = state.wrapping_add(0x9E3779B97F4A7C15);
    let mut z = next;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
    (z ^ (z >> 31), next)
}

#[cfg(test)]
mod tests {
    use crate::*;
    use std::collections::HashMap;

    fn walk(pos: &Position, depth: u8, seen: &mut HashMap<u64, String>, collisions: &mut usize) {
        // FEN without the move counters identifies the position
        let fen = pos.fen_string();
        let key: String = fen.split(' ').take(4).collect::<Vec<_>>().join(" ");
        if let Some(other) = seen.insert(pos.zobrist_hash, key.clone()) {
            if other != key {
                *collisions += 1;
            }
        }
        if depth == 0 {
            return
        }
        for m in pos.generate_moves() {
            let mut next = *pos;
            next.make_move(m);
            walk(&next, depth - 1, seen, collisions);
        }
    }

    #[test]
    fn no_hash_collisions_four_plies_deep() {
        let mut seen = HashMap::new();
        let mut collisions = 0;
        walk(&Position::start_pos(), 4, &mut seen, &mut collisions);
        assert!(seen.len() > 70_000);
        assert_eq!(collisions, 0, "{collisions} distinct positions share a hash");
    }
}
