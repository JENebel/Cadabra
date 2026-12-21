//! Static exchange evaluation: does a capture sequence on one square win material?

use super::*;
use PieceType::*;

/// Piece values for SEE, indexed by PieceType
const SEE_VALUES: [i32; 6] = [100, 320, 330, 500, 900, 20000];

#[inline(always)]
fn see_value(pt: PieceType) -> i32 {
    if pt == Empty { 0 } else { SEE_VALUES[pt as usize] }
}

impl Position {
    /// All pieces of both colors attacking `sq`, given the occupancy `occ`
    fn attackers_to(&self, sq: u8, occ: Bitboard) -> u64 {
        let bishops = (self.bb(Color::White, Bishop) | self.bb(Color::Black, Bishop)
            | self.bb(Color::White, Queen) | self.bb(Color::Black, Queen)).as_u64();
        let rooks = (self.bb(Color::White, Rook) | self.bb(Color::Black, Rook)
            | self.bb(Color::White, Queen) | self.bb(Color::Black, Queen)).as_u64();
        let knights = (self.bb(Color::White, Knight) | self.bb(Color::Black, Knight)).as_u64();
        let kings = (self.bb(Color::White, King) | self.bb(Color::Black, King)).as_u64();

        (pawn_attacks(sq, Color::White) & self.bb(Color::Black, Pawn).as_u64())
            | (pawn_attacks(sq, Color::Black) & self.bb(Color::White, Pawn).as_u64())
            | (knight_attacks(sq) & knights)
            | (king_attacks(sq) & kings)
            | (d12_attacks(sq, occ) & bishops)
            | (hv_attacks(sq, occ) & rooks)
    }

    /// True if the static exchange value of `m` is at least `threshold`.
    /// Promotions, en passant and castling are treated as neutral.
    pub fn see_ge(&self, m: Move, threshold: i32) -> bool {
        if m.is_promotion() || m.is_enpassant() || m.is_castle_ks() || m.is_castle_qs() {
            return 0 >= threshold
        }

        let from = m.src();
        let to = m.dst();

        let mut swap = see_value(self.piece_type_at(to)) - threshold;
        if swap < 0 {
            return false
        }
        swap = see_value(self.piece_type_at(from)) - swap;
        if swap <= 0 {
            return true
        }

        let bishops = (self.bb(Color::White, Bishop) | self.bb(Color::Black, Bishop)
            | self.bb(Color::White, Queen) | self.bb(Color::Black, Queen)).as_u64();
        let rooks = (self.bb(Color::White, Rook) | self.bb(Color::Black, Rook)
            | self.bb(Color::White, Queen) | self.bb(Color::Black, Queen)).as_u64();

        let mut occ = self.all_occupancies.as_u64() ^ (1u64 << from) ^ (1u64 << to);
        let mut attackers = self.attackers_to(to, Bitboard(occ));
        let mut stm = self.active_color;
        let mut res = 1;

        loop {
            stm = stm.opposite();
            attackers &= occ;
            let stm_attackers = attackers & self.color_bb(stm).as_u64();
            if stm_attackers == 0 {
                break
            }
            res ^= 1;

            // Least valuable attacker
            let mut pt = Pawn;
            let mut bb = 0;
            for p in [Pawn, Knight, Bishop, Rook, Queen, King] {
                bb = stm_attackers & self.bb(stm, p).as_u64();
                if bb != 0 {
                    pt = p;
                    break
                }
            }

            if pt == King {
                // The king can only capture if the square is no longer defended
                return if attackers & self.color_bb(stm.opposite()).as_u64() & occ != 0 { res ^ 1 == 1 } else { res == 1 }
            }

            swap = SEE_VALUES[pt as usize] - swap;
            if swap < res {
                break
            }

            occ ^= bb & bb.wrapping_neg();
            // Reveal x-ray attackers behind the captured piece
            if matches!(pt, Pawn | Bishop | Queen) {
                attackers |= d12_attacks(to, Bitboard(occ)) & bishops;
            }
            if matches!(pt, Rook | Queen) {
                attackers |= hv_attacks(to, Bitboard(occ)) & rooks;
            }
        }

        res == 1
    }
}

#[cfg(test)]
mod tests {
    use crate::*;

    fn see(fen: &str, mv: &str, threshold: i32) -> bool {
        let pos = Position::from_fen(fen).unwrap();
        let m = pos.generate_moves().find(|m| m.to_string() == mv).expect("move not found");
        pos.see_ge(m, threshold)
    }

    #[test]
    fn see_cases() {
        // Pawn takes undefended knight
        assert!(see("4k3/8/8/3n4/4P3/8/8/4K3 w - - 0 1", "e4d5", 320));
        // Queen takes pawn defended by pawn: loses
        assert!(!see("4k3/8/2p5/3p4/8/8/3Q4/4K3 w - - 0 1", "d2d5", 0));
        // Doubled rooks against rook defended by rook: wins a rook
        assert!(see("3rk3/8/8/3r4/8/8/3R4/3RK3 w - - 0 1", "d2d5", 500));
        assert!(!see("3rk3/8/8/3r4/8/8/3R4/3RK3 w - - 0 1", "d2d5", 501));
        // Rook takes rook defended by rook, no support: equal trade
        assert!(see("3rk3/8/8/3r4/8/8/3R4/4K3 w - - 0 1", "d2d5", 0));
        assert!(!see("3rk3/8/8/3r4/8/8/3R4/4K3 w - - 0 1", "d2d5", 1));
        // Bishop x-ray behind pawn: pawn takes knight, recapture, bishop recaptures
        assert!(see("4k3/8/2n5/1n6/P7/8/8/4K1B1 w - - 0 1", "a4b5", 320));
        // Knight takes pawn defended by bishop: loses 220
        assert!(!see("4k3/8/5b2/4p3/8/3N4/8/4K3 w - - 0 1", "d3e5", 0));
        assert!(see("4k3/8/5b2/4p3/8/3N4/8/4K3 w - - 0 1", "d3e5", -220));
        // Quiet move to an attacked square
        assert!(!see("4k3/8/8/2p5/8/8/8/1R2K3 w - - 0 1", "b1b4", 0));
        assert!(see("4k3/8/8/8/8/8/8/1R2K3 w - - 0 1", "b1b4", 0));
    }
}
