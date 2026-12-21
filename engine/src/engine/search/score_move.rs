use super::*;

pub const PV_MOVE_SCORE: u16 = 30000;
const BASE_CAPTURE_SCORE: u16 = 29000;
/// Captures scored below this (other than the TT move) failed SEE >= 0
pub const GOOD_CAPTURE_MIN: u16 = 100;
const BASE_KILLER_SCORE: u16 = 28000;

///[attacker][victim]
pub const MVV_LVA: [[u16; 6]; 6] = [
    [105, 205, 305, 405, 505, 605],
    [104, 204, 304, 404, 504, 604],
    [103, 203, 303, 403, 503, 603],
    [102, 202, 302, 402, 502, 602],
    [101, 201, 301, 401, 501, 601],
    [100, 200, 300, 400, 500, 600],
];

impl Move {
    #[inline(always)]
    pub fn score_move(&self, pos: &Position, context: &mut SearchContext, tt_move: Move, ply: u8) -> u16 {
        if *self == tt_move {
            return PV_MOVE_SCORE
        }

        // Special case for enpassant
        if self.is_enpassant() {
            return MVV_LVA[0][0] // Pawn x Pawn
        }
    
        let src = self.src();
        let dst = self.dst();
        
        // Captures
        if self.is_capture() {
            let src_piece = pos.piece_type_at(src);
            let dst_piece = pos.piece_type_at(dst);
    
            let mvv_lva = MVV_LVA[src_piece.index(Color::White)][dst_piece.index(Color::White)];
            // Captures that lose material (SEE < 0) go after the quiet moves
            // (a score below GOOD_CAPTURE_MIN then means SEE < 0)
            if !pos.see_ge(*self, 0) {
                return mvv_lva / 100
            }
            let ch = context.capture_score(src_piece.index(pos.active_color), dst as usize, dst_piece as usize);
            return (BASE_CAPTURE_SCORE as i32 + mvv_lva as i32 + ch / 128) as u16
        }

        // Quiet promotions: queen with the good captures, underpromotions last
        if self.is_promotion() {
            return if self.promotion() == PieceType::Queen { BASE_CAPTURE_SCORE + 800 } else { 1 }
        }

        // Killer moves
        for i in 0..KILLER_MOVE_COUNT {
            if Some(*self) == context.killer_moves[i][ply as usize] {
                return BASE_KILLER_SCORE - i as u16
            }
        }

        // Quiet moves by history: map [-3*HIST_MAX, 3*HIST_MAX] into [10, 19010], below killers, above bad captures
        let (color, piece) = pos.piece_at(src);
        let h = context.quiet_score(piece.index(color), src as usize, dst as usize, ply) + 3 * HIST_MAX;
        (10 + h.clamp(0, 6 * HIST_MAX) * 19000 / (6 * HIST_MAX)) as u16
    }
}
