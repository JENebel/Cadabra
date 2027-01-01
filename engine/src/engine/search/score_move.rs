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

/// What move scoring needs of a node, read once for all its moves: the killers at the ply and
/// where the continuation histories of the moves 1 and 2 plies back start
pub struct NodeScorer {
    killers: [Option<Move>; KILLER_MOVE_COUNT],
    /// cont_hist offsets (cont_index with piece and to 0) of the moves 1 and 2 plies back
    cont: [Option<usize>; 2],
}

impl NodeScorer {
    #[inline(always)]
    pub fn new(context: &SearchContext, ply: u8) -> Self {
        let cont = std::array::from_fn(|i| {
            let back = i as u8 + 1;
            if ply < back {
                return None
            }
            let prev = context.move_stack[(ply - back) as usize];
            (prev != STACK_NONE).then(|| cont_index(prev, 0, 0))
        });
        Self { killers: std::array::from_fn(|i| context.killer_moves[i][ply as usize]), cont }
    }
}

impl Move {
    /// Ordering score (as SearchContext::quiet_score for quiet moves, with the node's values read once)
    #[inline(always)]
    pub fn score_move(&self, pos: &Position, context: &SearchContext, node: &NodeScorer, tt_move: Move) -> u16 {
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
            if Some(*self) == node.killers[i] {
                return BASE_KILLER_SCORE - i as u16
            }
        }

        // Quiet moves by history: map [-3*HIST_MAX, 3*HIST_MAX] into [10, 19010], below killers, above bad captures.
        // A quiet move is always the side to move's piece.
        let piece = pos.piece_type_at(src).index(pos.active_color);
        let (from, to) = (src as usize, dst as usize);
        // Safety: the indices are those of quiet_score, within the tables
        let mut h = unsafe {
            *context.quiet_hist.get_unchecked(piece).get_unchecked(to) as i32
                + *context.from_to_hist.get_unchecked(from_to_index(piece, from, to)) as i32
        };
        for base in node.cont.into_iter().flatten() {
            h += unsafe { *context.cont_hist.get_unchecked(base + piece * 64 + to) } as i32;
        }
        let h = h + 3 * HIST_MAX;
        (10 + h.clamp(0, 6 * HIST_MAX) * 19000 / (6 * HIST_MAX)) as u16
    }
}
