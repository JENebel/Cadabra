use crate::{PV_MOVE_SCORE, GOOD_CAPTURE_MIN, Position, SearchContext, Evaluator, HashFlag, engine::PieceType, MAX_DEPTH, QS_DELTA, engine::moove::Move, engine::move_gen::MoveList};

const DELTA_VALUES: [i16; 7] = [100, 320, 330, 500, 900, 0, 0];

/// Quiescence search: captures only (all evasions when in check), stand pat on the corrected static eval
#[inline(always)]
pub fn quiescence(pos: &Position, mut alpha: i16, beta: i16, ply: u8, in_check: bool, context: &mut SearchContext, evaluator: impl Evaluator + Copy) -> i16 {
    context.nodes += 1;
    context.seldepth = context.seldepth.max(ply);

    debug_assert_eq!(in_check, pos.is_in_check());

    if ply >= MAX_DEPTH - 1 {
        return context.evaluate(pos, ply, evaluator).clamp(alpha, beta)
    }

    // TT cutoffs (entries always have depth >= 0, which is enough here), and the TT move for ordering
    let mut tt_move = Move::NULL;
    if let Some(entry) = context.search.tt.probe(pos.zobrist_hash, ply) {
        tt_move = entry.best_move;
        match entry.flag {
            HashFlag::Exact => return entry.score,
            HashFlag::LowerBound if entry.score >= beta => return entry.score,
            HashFlag::UpperBound if entry.score <= alpha => return entry.score,
            _ => {}
        }
    }

    // Stand pat (also when in check, for a beta cutoff; evasions are still searched)
    let eval = context.corrected_eval(pos, ply, evaluator);
    if eval >= beta {
        if !in_check {
            context.search.tt.record(pos.zobrist_hash, Move::NULL, 0, eval, HashFlag::LowerBound, ply, context.tt_age);
        }
        return beta
    }
    if eval > alpha && !in_check {
        alpha = eval;
    }

    // Generate moves: all evasions when in check, otherwise captures only
    let mut move_list = MoveList::new();
    if in_check { pos.generate_moves_into(&mut move_list) } else { pos.generate_captures_into(&mut move_list) }

    move_list.score(pos, context, tt_move, ply);
    let original_alpha = alpha;
    let mut best_move = Move::NULL;

    let delta = QS_DELTA.get() as i16;
    while let Some((moove, order)) = move_list.pop_best_scored() {
        // Delta pruning: the capture can't raise alpha even with a margin
        if delta > 0 && !in_check && !moove.is_promotion() {
            let victim = if moove.is_enpassant() { PieceType::Pawn } else { pos.piece_type_at(moove.dst()) };
            if eval + DELTA_VALUES[victim as usize] + delta <= alpha {
                continue
            }
        }

        // Skip captures that lose material (move scoring already ran SEE, except for the TT move)
        if !in_check && !moove.is_promotion()
            && if order == PV_MOVE_SCORE { !pos.see_ge(moove, 0) } else { moove.is_capture() && order < GOOD_CAPTURE_MIN } {
            continue
        }

        context.nnue_push(pos, moove, ply);
        let mut copy = *pos;
        copy.make_move(moove);
        context.search.tt.prefetch(copy.zobrist_hash);

        let score = -quiescence(&copy, -beta, -alpha, ply + 1, copy.is_in_check(), context, evaluator);

        if score > alpha {
            alpha = score;
            best_move = moove;

            if score >= beta {
                context.search.tt.record(pos.zobrist_hash, moove, 0, beta, HashFlag::LowerBound, ply, context.tt_age);
                return beta;
            }
        }
    }

    let flag = if alpha > original_alpha { HashFlag::Exact } else { HashFlag::UpperBound };
    context.search.tt.record(pos.zobrist_hash, best_move, 0, alpha, flag, ply, context.tt_age);

    alpha
}
