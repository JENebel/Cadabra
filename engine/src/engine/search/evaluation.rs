use std::ops::{Add, Sub};

use super::*;
use Color::*;
use PieceType::*;
use const_for::*;

pub type WeightArray = [i16; WEIGHT_COUNT];

pub const WEIGHTS: WeightArray = EVAL_CONSTS;
pub const WEIGHT_COUNT: usize = 831 + EXTRA_COUNT;

/// Layout of EVAL_EXTRA, the newer evaluation terms (one flat array; offsets below)
pub mod extra {
    /// Mobility by number of safe-ish target squares (not own pieces), early then late
    pub const MOB_N_E: usize = 0;    // 9
    pub const MOB_N_L: usize = 9;
    pub const MOB_B_E: usize = 18;   // 14
    pub const MOB_B_L: usize = 32;
    pub const MOB_R_E: usize = 46;   // 15
    pub const MOB_R_L: usize = 61;
    pub const MOB_Q_E: usize = 76;   // 28
    pub const MOB_Q_L: usize = 104;
    /// Passed pawn by relative rank: (enemy king distance - own king distance) to its stop square, late
    pub const PASSED_KDIST_L: usize = 132;
    /// Passed pawn by relative rank whose stop square is occupied
    pub const PASSED_BLOCKED_E: usize = 140;
    pub const PASSED_BLOCKED_L: usize = 148;
    /// Per enemy rook or queen attacked by a knight or bishop; per enemy queen attacked by a rook
    pub const THREAT_MINOR_MAJOR_E: usize = 156;
    pub const THREAT_MINOR_MAJOR_L: usize = 157;
    pub const THREAT_ROOK_QUEEN_E: usize = 158;
    pub const THREAT_ROOK_QUEEN_L: usize = 159;
    /// By number of pieces attacking the enemy king zone (capped at 7)
    pub const KING_ATTACKERS_E: usize = 160;
    pub const KING_ATTACKERS_L: usize = 168;
    /// Knight / bishop on relative rank 4-6 defended by a friendly pawn
    pub const OUTPOST_N_E: usize = 176;
    pub const OUTPOST_N_L: usize = 177;
    pub const OUTPOST_B_E: usize = 178;
    pub const OUTPOST_B_L: usize = 179;
    /// Safe checks by knight, bishop, rook, queen: squares that would check the enemy king, are
    /// attacked by such a piece, not occupied by an own piece and not attacked by an enemy pawn
    pub const SAFE_CHECK_E: usize = 180; // 4
    pub const SAFE_CHECK_L: usize = 184;
    /// King danger by attack units on the enemy king zone (N/B 2, R 3, Q 5 per attacker, capped at 15)
    pub const KING_DANGER_E: usize = 188; // 16
    pub const KING_DANGER_L: usize = 204;
    /// Enemy knight, bishop, rook or queen attacked by us and not defended
    pub const HANGING_E: usize = 220;
    pub const HANGING_L: usize = 221;
    /// Undefended enemy pawn attacked by our knight, bishop or rook
    pub const WEAK_PAWN_E: usize = 222;
    pub const WEAK_PAWN_L: usize = 223;
    /// Undefended enemy piece or pawn attacked by our king
    pub const KING_THREAT_E: usize = 224;
    pub const KING_THREAT_L: usize = 225;
    /// Enemy pieces a safe pawn push would attack
    pub const PUSH_THREAT_E: usize = 226;
    pub const PUSH_THREAT_L: usize = 227;
    /// Backward pawn: no friendly pawn beside or behind on the adjacent files, stop square attacked by an enemy pawn
    pub const BACKWARD_E: usize = 228;
    pub const BACKWARD_L: usize = 229;
    /// Late-only isolated pawn and (per extra pawn) doubled pawn terms
    pub const ISOLATED_L: usize = 230;
    pub const STACKED_L: usize = 231;
    /// Pawn with a friendly pawn beside it, by relative rank
    pub const PHALANX_E: usize = 232; // 8
    pub const PHALANX_L: usize = 240;
    /// Passed pawn by relative rank whose stop square is empty and not attacked by the enemy, late
    pub const PASSED_FREE_L: usize = 248; // 8
    /// Passed pawn by relative rank whose whole path is empty and not attacked by the enemy, late
    pub const PASSED_SAFE_L: usize = 256; // 8
    /// Own rook behind a passed pawn on its file
    pub const ROOK_BEHIND_E: usize = 264;
    pub const ROOK_BEHIND_L: usize = 265;
    /// King shelter, per file around the king: relative rank of the nearest own pawn in front (0 = none), early
    pub const SHELTER_E: usize = 266; // 8
    /// Pawn storm, per file around the king: relative rank of the nearest enemy pawn in front (0 = none), early
    pub const STORM_E: usize = 274; // 8
}
pub const EXTRA_COUNT: usize = 282;
/// Light squares (a8 = square 0 is light)
const LIGHT_SQUARES: u64 = 0xAA55_AA55_AA55_AA55;
/// Endgame scale (of 64) for pure opposite-colored bishop endings and for a pawnless side ahead by at most a minor
const OCB_SCALE: i32 = 32;
const PAWNLESS_SCALE: i32 = 16;
/// King danger attack units per attacking knight, bishop, rook, queen
const ATTACK_UNITS: [usize; 4] = [2, 2, 3, 5];

/// The pawn-only part of the evaluation (cached in the pawn hash table)
#[derive(Clone, Copy, Default)]
pub struct PawnInfo {
    /// Pawn-only score, white minus black, (early, late)
    pub score: (i16, i16),
    /// Passed pawns per color
    pub passed: [u64; 2],
}

#[inline(always)]
fn distance(a: usize, b: usize) -> i16 {
    let df = (a % 8) as i16 - (b % 8) as i16;
    let dr = (a / 8) as i16 - (b / 8) as i16;
    df.abs().max(dr.abs())
}
//pub const WEIGHTS: [i16; 798] = [332, 348, 533, 1005, 330, 334, 508, 971, 18, 2, 7, -7, 6, -4, -5, -2, 343, 100, 162, 9, -34, 6, 199, -7, 57, 74, 66, -7, 64, 25, 90, 40, 15, 33, -10, 18, 2, 68, 16, -8, -49, 24, -33, -11, -6, 15, 35, -44, -29, -22, 0, 11, 22, 28, 20, 23, -37, 22, -51, -42, 3, 32, 36, -14, 78, 21, -1, 11, -8, 9, 3, 5, 6, -6, 0, 4, 4, 1, 5, -6, -25, 107, 36, 44, 99, 63, 17, 96, 65, 37, 66, 9, 6, 7, 19, 36, 35, 38, 19, 3, -5, -7, -6, 16, 46, 2, 8, -23, -16, -6, -16, 19, 22, 30, -21, -14, 13, -6, -6, 1, 32, 14, 26, 5, 28, 1, -8, 7, 79, 41, 24, 16, -3, 4, 10, -4, -78, -65, 1, -34, -19, -36, -47, -87, -79, 29, 76, 76, 51, 48, 12, -40, -15, 98, 82, 51, 106, 83, 47, -22, -17, 4, 48, 83, 54, 21, 3, 48, -1, -10, 11, 0, 53, 57, 52, 16, -15, 37, 10, 22, 48, 8, 6, 63, -82, -103, -37, -9, -32, 35, -77, -1, -14, 12, -45, -22, -58, 35, -19, -225, 33, -43, 18, -32, -51, -22, -83, -68, -11, 40, -2, 12, -28, -14, -46, -81, -28, -4, 11, 13, -1, -28, -21, -46, -58, 27, 10, 24, 24, -21, 2, -52, -12, -8, 6, 19, 15, 16, -19, -28, -42, -56, 0, -3, -2, -26, -27, -88, -54, -23, -30, -29, 19, -2, 12, -45, -135, -20, -62, -42, -24, -69, -55, -11, 61, 74, -35, 12, -63, -12, -10, 21, -40, -4, -31, 27, -22, 78, 15, -3, 31, 11, 9, 21, -10, 57, 112, 47, 12, 38, 18, 32, 13, 55, -11, -26, -12, 20, -16, 6, 50, 15, 29, -21, -3, -20, 25, 8, 10, 13, 26, -1, 99, -23, 120, 24, -6, 30, 38, -31, -64, -41, -4, -15, 8, -37, -110, -149, 1, -17, -7, -2, -10, -13, -23, -21, 14, 20, 16, -17, 18, -11, 17, -67, -22, 12, -6, 9, 24, 13, 0, 5, 10, 40, 14, 24, 23, -20, 36, -5, -11, 28, -11, 39, -10, 18, -22, -27, 0, 8, 15, -4, 21, 3, -37, 13, -36, -35, -54, 17, -12, -20, 0, -55, -43, -27, -26, -10, -13, -55, -27, -10, 28, 83, 44, 61, 25, 58, 119, 98, 51, 23, 63, 120, 129, 96, 123, 68, -51, 44, 56, 41, 61, 58, 105, 87, -6, -26, 14, 48, 23, 2, 20, 21, 9, -121, -32, 13, 22, 5, 56, -13, -26, -53, -24, -22, -23, -31, -5, -9, 16, -12, 16, -12, 3, 21, -48, -5, -9, 3, 6, 11, -4, -11, -71, -21, 6, 0, 16, 12, 16, 31, 22, -1, 26, 22, 17, -13, -19, 7, -8, -1, 43, 12, 11, 8, -7, 6, -4, 6, 24, 18, 20, 5, -6, 19, 15, 14, 4, 44, 22, 2, -10, 9, -11, 3, 11, 9, 9, 7, -14, -10, -15, -24, -21, -27, -22, 5, -21, -20, -29, -30, 6, -24, -16, 2, -19, -27, -18, -44, 6, -7, 57, 11, 86, 102, 182, 39, 22, -22, 5, -4, 10, 33, -90, 63, -10, -26, 16, 9, 19, 32, 65, 52, 12, -19, 5, -17, 67, 35, -9, -39, 3, 0, -1, -41, -11, -7, -6, -26, 18, -20, -7, 4, -7, 21, -2, 2, 6, -13, -10, 47, 32, 15, -22, -43, 28, -4, -38, -4, 31, -54, 3, -127, 3, 40, 25, 43, -9, 6, -66, -1, 27, 65, 61, 34, 32, 18, 35, 10, 17, 36, 20, 17, 49, 2, 16, 18, -4, 41, 48, 41, 13, 46, 51, 4, -8, 47, 39, 43, 16, 54, 43, 25, 26, 4, 28, 16, 18, -13, -1, -24, 22, -18, -14, -60, -29, -28, -41, -96, -14, 12, -31, -58, -54, -44, 8, -56, -35, 117, 67, 201, 112, 225, 167, -9, 112, 147, 11, 0, 49, -127, 11, -72, 50, 68, -27, -57, -71, -150, -251, -91, 24, 25, -17, -103, -84, -86, -27, -58, 59, -73, -24, -12, -38, 19, -45, -57, -39, 28, 16, -33, 41, 2, -30, -51, 105, 16, 34, -108, -5, 0, -10, 21, -129, 53, 36, -95, -4, -53, 3, 29, -72, 15, 14, 42, 21, -2, 39, -51, 25, 11, 49, 38, 43, 39, 61, 20, 16, 34, 47, 62, 50, 36, 22, 33, 18, 23, 41, 48, 43, 32, 35, 15, -23, 58, 24, 24, 22, 21, 22, 6, 6, -11, 2, 15, 16, 10, 13, -2, -33, 9, 1, 26, 18, -5, -10, -18, 62, -48, 0, -2, -46, -21, -40, -59, 9, 13, 15, 15, 34, 56, 76, 120, 233, 228, 6, 7, 3, -3, 4, -2, 1, 3, -4, -1, 2, -2];

/// Mirror positional score tables for opposite side
const MIRROR: [usize; 64] = 
[
	56, 57, 58, 59, 60, 61, 62, 63,
	48, 49, 50, 51, 52, 53, 54, 55,
	40, 41, 42, 43, 44, 45, 46, 47,
	32, 33, 34, 35, 36, 37, 38, 39,
	24, 25, 26, 27, 28, 29, 30, 31,
	16, 17, 18, 19, 20, 21, 22, 23,
	8,  9,  10, 11, 12, 13, 14, 15,
	0,  1,  2,  3,  4,  5,  6,  7
];

const PAWN_PHASE: i16 = 0;
const KNIGHT_PHASE: i16 = 1;
const BISHOP_PHASE: i16 = 1;
const ROOK_PHASE: i16 = 2;
const QUEEN_PHASE: i16 = 4;
const TOTAL_PHASE: i16 = PAWN_PHASE * 16 + KNIGHT_PHASE * 4 + BISHOP_PHASE * 4 + ROOK_PHASE * 4 + QUEEN_PHASE * 2;

const ISOLATED_MASKS: [u64; 64] = generate_isolated_pawn_masks();
const WHITE_PASSED_PAWN_MASKS: [u64; 64] = generate_passed_pawn_masks(true);
const BLACK_PASSED_PAWN_MASKS: [u64; 64] = generate_passed_pawn_masks(false);

macro_rules! cond_val {
    ($cond: expr; $val: expr) => {
        if $cond { $val } else { 0 }
    };
}

struct ScorePair(i16, i16);

impl ScorePair {
    const ZERO: ScorePair = ScorePair(0, 0);

    fn early(&self) -> i16 { self.0 }
    fn late(&self) -> i16 { self.1 }
}

impl From<(i16, i16)> for ScorePair {
    fn from((early, late): (i16, i16)) -> ScorePair {
        ScorePair(early, late)
    }
}

impl Add<ScorePair> for ScorePair {
    type Output = ScorePair;

    fn add(self, rhs: ScorePair) -> ScorePair {
        ScorePair(self.0 + rhs.0, self.1 + rhs.1)
    }
}

impl Sub<ScorePair> for ScorePair {
    type Output = ScorePair;

    fn sub(self, rhs: ScorePair) -> ScorePair {
        ScorePair(self.0 - rhs.0, self.1 - rhs.1)
    }
}

impl Add<i16> for ScorePair {
    type Output = ScorePair;

    fn add(self, rhs: i16) -> ScorePair {
        ScorePair(self.0 + rhs, self.1 + rhs)
    }
}

impl Sub<i16> for ScorePair {
    type Output = ScorePair;

    fn sub(self, rhs: i16) -> ScorePair {
        ScorePair(self.0 - rhs, self.1 - rhs)
    }
}

impl Position {
    pub fn count_pieces(&self, piece: PieceType) -> i16 {
        (self.bb(White, piece).pop_count() + self.bb(Black, piece).pop_count()) as i16
    }

    #[inline(always)]
    pub fn evaluate(&self, evaluator: impl Evaluator) -> i16 {
        let pawns = self.pawn_eval(&evaluator);
        self.evaluate_with_pawns(evaluator, &pawns)
    }

    /// Everything that depends only on the pawns (material, piece-square scores, structure),
    /// white minus black, as (early, late). Cached by the search in a pawn hash table.
    #[inline(always)]
    pub fn pawn_eval(&self, evaluator: &impl Evaluator) -> PawnInfo {
        let mut score: ScorePair = ScorePair::ZERO;
        let mut passed_bb = [0u64; 2];
        for color in [White, Black] {
            let bb = Pawn.index(color);
            for square in self.bitboards[bb].map(|sq| sq as usize) {
                let piece_square_index = match color {
                    White => square,
                    Black => MIRROR[square]
                };

                // Stacked pawn penalty
                let stacked_pawns = (self.bb(color, Pawn) & FILE_MASKS[square]).pop_count() as i16;
                let stack_penalty = (stacked_pawns - 1) * evaluator.stacked_pawn_penalty();

                // Isolated pawn penalty
                let isolated_penalty = cond_val!((self.bb(color, Pawn) & ISOLATED_MASKS[square]).is_empty(); evaluator.isolated_pawn_penalty());

                // Passed pawn bonus, plus an extra endgame-only bonus
                let (passed, rank) = match color {
                    White => ((self.bb(Black, Pawn) & WHITE_PASSED_PAWN_MASKS[square]).is_empty(), LOOKUP_RANK[square]),
                    Black => ((self.bb(White, Pawn) & BLACK_PASSED_PAWN_MASKS[square]).is_empty(), 7 - LOOKUP_RANK[square]),
                };
                if passed {
                    passed_bb[color as usize] |= 1u64 << square;
                }
                let passed_pawn_bonus = cond_val!(passed; evaluator.passed_pawn_bonus()[rank]);
                let passed_late = cond_val!(passed; evaluator.passed_pawn_late()[rank]);

                let s = -stack_penalty - isolated_penalty + passed_pawn_bonus;

                // Phalanx, backward, and late-only isolated / doubled terms
                let x = evaluator.extra();
                let own = self.bb(color, Pawn).0;
                let file = square % 8;
                let row = square / 8;
                let beside = (if file > 0 { 1u64 << (square - 1) } else { 0 }) | (if file < 7 { 1u64 << (square + 1) } else { 0 });
                let isolated = own & ISOLATED_MASKS[square] == 0;
                let (behind_or_level, stop) = match color {
                    White => (!0u64 << (row * 8), square - 8),
                    Black => (if row == 7 { !0u64 } else { (1u64 << ((row + 1) * 8)) - 1 }, square + 8),
                };
                let backward = !isolated && own & ISOLATED_MASKS[square] & behind_or_level == 0
                    && self.bb(color.opposite(), Pawn).0 & pawn_attacks(stop as u8, color) != 0;
                let mut st = ScorePair::ZERO;
                if own & beside != 0 {
                    st = st + ScorePair(x[extra::PHALANX_E + rank], x[extra::PHALANX_L + rank]);
                }
                if backward {
                    st = st + ScorePair(x[extra::BACKWARD_E], x[extra::BACKWARD_L]);
                }
                st = st + ScorePair(0, cond_val!(isolated; x[extra::ISOLATED_L]) + (stacked_pawns - 1) * x[extra::STACKED_L]);

                // Defended by a friendly pawn
                let (sup_early, sup_late) = if !(self.bb(color, Pawn) & pawn_attacks(square as u8, color.opposite())).is_empty() {
                    (evaluator.supported_pawn_early(), evaluator.supported_pawn_late())
                } else { (0, 0) };

                let eval = ScorePair(
                    s + evaluator.pawn_scores_early()[piece_square_index] + sup_early,
                    s + passed_late + evaluator.pawn_scores_late()[piece_square_index] + sup_late,
                ) + st;

                // Material weights are signed per color; the positional part is from the pawn's side
                score = score + ScorePair(evaluator.material_weights_early()[bb], evaluator.material_weights_late()[bb]);
                score = match color {
                    White => score + eval,
                    Black => score - eval,
                };
            }
        }
        PawnInfo { score: (score.early(), score.late()), passed: passed_bb }
    }

    /// The full evaluation, given the pawn-only part from pawn_eval
    #[inline(always)]
    pub fn evaluate_with_pawns(&self, evaluator: impl Evaluator, pawns: &PawnInfo) -> i16 {
        let mut score: ScorePair = ScorePair::from(pawns.score);
        let x = evaluator.extra();
        let kings = [self.king_position(White) as usize, self.king_position(Black) as usize];

        // Squares around each king, indexed by the king's color
        let king_zone = |c: Color| {
            let k = self.king_position(c);
            king_attacks(k) | Bitboard(1u64 << k)
        };
        let zones = [king_zone(White), king_zone(Black)];
        let ka_early = evaluator.king_attack_early();
        let ka_late = evaluator.king_attack_late();

        // Squares attacked by each side's pawns (square 0 = a8: white pawns move to lower squares)
        let (wp, bp) = (self.bb(White, Pawn).0, self.bb(Black, Pawn).0);
        let not_a = !FILE_MASKS[0];
        let not_h = !FILE_MASKS[7];
        let pawn_attacks_by = [
            ((wp >> 7) & not_a) | ((wp >> 9) & not_h),
            ((bp << 7) & not_h) | ((bp << 9) & not_a),
        ];
        let all_pawns = wp | bp;
        let occ = self.all_occupancies;
        // Squares attacked per side: by anything, by knights and bishops, by rooks
        let mut att_all = [
            pawn_attacks_by[0] | king_attacks(kings[0] as u8),
            pawn_attacks_by[1] | king_attacks(kings[1] as u8),
        ];
        let mut att_minor = [0u64; 2];
        let mut att_rook = [0u64; 2];

        for color in [White, Black] {
            let opp = color.opposite() as usize;
            let enemy_zone = zones[opp];
            let enemy_pawn_attacks = pawn_attacks_by[opp];
            // Mobility counts squares not occupied by own pieces and not attacked by enemy pawns
            let mobility_area = !self.color_bb(color) & Bitboard(!enemy_pawn_attacks);
            // Squares from which each piece type would check the enemy king (safe from enemy pawns)
            let ek = kings[opp] as u8;
            let check_safe = !(self.color_bb(color).0 | enemy_pawn_attacks);
            let (ck_d, ck_hv) = (d12_attacks(ek, occ) & check_safe, hv_attacks(ek, occ) & check_safe);
            let check_squares = [knight_attacks(ek) & check_safe, ck_d, ck_hv, ck_d | ck_hv];
            let mut attack_units = 0usize;
            let own_pawns = self.bb(color, Pawn).0;
            let pst_index = |sq: usize| match color { White => sq, Black => MIRROR[sq] };
            let mut s = ScorePair::ZERO;

            // Material (signed per color, so it is added the same way for both sides)
            let mut material = ScorePair::ZERO;
            for piece in [Knight, Bishop, Rook, Queen, King] {
                let bb = piece.index(color);
                let n = self.bitboards[bb].pop_count() as i16;
                material = material + ScorePair(n * evaluator.material_weights_early()[bb], n * evaluator.material_weights_late()[bb]);
            }

            let own_pawn_attacks = pawn_attacks_by[color as usize];
            let enemy_queens = self.bb(color.opposite(), Queen).0;
            let enemy_majors = self.bb(color.opposite(), Rook).0 | enemy_queens;
            let rel_rank = |sq: usize| if color == White { LOOKUP_RANK[sq] } else { 7 - LOOKUP_RANK[sq] };
            let mut king_attackers = 0usize;

            // Mobility (linear and by count), king zone attacks and pawn threats for one piece
            macro_rules! piece_terms {
                ($sq: expr, $attacks: expr, $i: expr, $mob_early: expr, $mob_late: expr, $mob_e: expr, $mob_l: expr) => {{
                    let attacks: u64 = $attacks;
                    att_all[color as usize] |= attacks;
                    if $i < 2 { att_minor[color as usize] |= attacks } else if $i == 2 { att_rook[color as usize] |= attacks }
                    let move_cnt = (attacks & mobility_area).pop_count() as i16;
                    let ka = (attacks & enemy_zone).pop_count() as i16;
                    king_attackers += (ka > 0) as usize;
                    attack_units += if ka > 0 { ATTACK_UNITS[$i] } else { 0 };
                    let checks = (attacks & check_squares[$i]).count_ones() as i16;
                    let mut t = ScorePair(
                        $mob_early * move_cnt + ka * ka_early[$i] + x[$mob_e + move_cnt as usize] + checks * x[extra::SAFE_CHECK_E + $i],
                        $mob_late * move_cnt + ka * ka_late[$i] + x[$mob_l + move_cnt as usize] + checks * x[extra::SAFE_CHECK_L + $i],
                    );
                    if enemy_pawn_attacks & (1u64 << $sq) != 0 {
                        t = t + ScorePair(evaluator.pawn_threat_early()[$i], evaluator.pawn_threat_late()[$i]);
                    }
                    t
                }};
            }

            // Threats on enemy rooks and queens, and outposts, for a knight or bishop
            macro_rules! minor_terms {
                ($sq: expr, $attacks: expr, $out_e: expr, $out_l: expr) => {{
                    let n = ($attacks & enemy_majors).count_ones() as i16;
                    let mut t = ScorePair(n * x[extra::THREAT_MINOR_MAJOR_E], n * x[extra::THREAT_MINOR_MAJOR_L]);
                    let r = rel_rank($sq);
                    if (3..=5).contains(&r) && own_pawn_attacks & (1u64 << $sq) != 0 {
                        t = t + ScorePair(x[$out_e], x[$out_l]);
                    }
                    t
                }};
            }

            for sq in self.bb(color, Knight).map(|sq| sq as usize) {
                let i = pst_index(sq);
                let attacks = knight_attacks(sq as u8);
                s = s + ScorePair(evaluator.knight_scores_early()[i], evaluator.knight_scores_late()[i])
                    + piece_terms!(sq, attacks, 0, evaluator.knight_mobility_bonus_early(), evaluator.knight_mobility_bonus_late(), extra::MOB_N_E, extra::MOB_N_L)
                    + minor_terms!(sq, attacks, extra::OUTPOST_N_E, extra::OUTPOST_N_L);
            }
            for sq in self.bb(color, Bishop).map(|sq| sq as usize) {
                let i = pst_index(sq);
                let attacks = d12_attacks(sq as u8, occ);
                s = s + ScorePair(evaluator.bishop_scores_early()[i], evaluator.bishop_scores_late()[i])
                    + piece_terms!(sq, attacks, 1, evaluator.bishop_mobility_bonus_early(), evaluator.bishop_mobility_bonus_late(), extra::MOB_B_E, extra::MOB_B_L)
                    + minor_terms!(sq, attacks, extra::OUTPOST_B_E, extra::OUTPOST_B_L);
            }
            for sq in self.bb(color, Rook).map(|sq| sq as usize) {
                let i = pst_index(sq);
                // Semi open and open file bonus
                let file = FILE_MASKS[sq];
                let files = cond_val!(own_pawns & file == 0; evaluator.semi_open_file_bonus())
                    + cond_val!(all_pawns & file == 0; evaluator.open_file_bonus());
                // Rook on the 7th rank
                let seventh = if rel_rank(sq) == 6 { ScorePair(evaluator.rook_seventh_early(), evaluator.rook_seventh_late()) } else { ScorePair::ZERO };
                let attacks = hv_attacks(sq as u8, occ);
                let on_queen = (attacks & enemy_queens).count_ones() as i16;
                s = s + ScorePair(evaluator.rook_scores_early()[i] + files, evaluator.rook_scores_late()[i] + files)
                    + piece_terms!(sq, attacks, 2, evaluator.rook_mobility_bonus_early(), evaluator.rook_mobility_bonus_late(), extra::MOB_R_E, extra::MOB_R_L)
                    + seventh
                    + ScorePair(on_queen * x[extra::THREAT_ROOK_QUEEN_E], on_queen * x[extra::THREAT_ROOK_QUEEN_L]);
            }
            for sq in self.bb(color, Queen).map(|sq| sq as usize) {
                let i = pst_index(sq);
                s = s + ScorePair(evaluator.queen_scores_early()[i], evaluator.queen_scores_late()[i])
                    + piece_terms!(sq, d12_attacks(sq as u8, occ) | hv_attacks(sq as u8, occ), 3, evaluator.queen_mobility_bonus_early(), evaluator.queen_mobility_bonus_late(), extra::MOB_Q_E, extra::MOB_Q_L);
            }

            // Number of pieces attacking the enemy king zone
            let n = king_attackers.min(7);
            s = s + ScorePair(x[extra::KING_ATTACKERS_E + n], x[extra::KING_ATTACKERS_L + n]);
            let u = attack_units.min(15);
            s = s + ScorePair(x[extra::KING_DANGER_E + u], x[extra::KING_DANGER_L + u]);

            // Passed pawns: king distances to the stop square, and blockers on it
            for sq in Bitboard(pawns.passed[color as usize]).map(|sq| sq as usize) {
                let r = rel_rank(sq);
                let stop = if color == White { sq - 8 } else { sq + 8 };
                let kd = distance(kings[opp], stop) - distance(kings[color as usize], stop);
                s = s + ScorePair(0, kd * x[extra::PASSED_KDIST_L + r]);
                if occ.0 & (1u64 << stop) != 0 {
                    s = s + ScorePair(x[extra::PASSED_BLOCKED_E + r], x[extra::PASSED_BLOCKED_L + r]);
                }
            }

            // King: open files are a penalty, friendly pieces and pawns around it a bonus
            let sq = self.king_position(color) as usize;
            let i = pst_index(sq);
            let file = FILE_MASKS[sq];
            let files = cond_val!(own_pawns & file == 0; evaluator.semi_open_file_bonus())
                + cond_val!(all_pawns & file == 0; evaluator.open_file_bonus());
            let around = king_attacks(sq as u8);
            let protectors = (around & self.color_bb(color)).pop_count() as i16;
            let shield = (around & own_pawns).count_ones() as i16;
            s = s + ScorePair(
                evaluator.king_scores_early()[i] - files + protectors * evaluator.protected_king_bonus_early() + shield * evaluator.pawn_shield_early(),
                evaluator.king_scores_late()[i] - files + protectors * evaluator.protected_king_bonus_late() + shield * evaluator.pawn_shield_late(),
            );

            // King shelter and pawn storm on the king's file and its neighbours (centre files b-g)
            let enemy_pawns = self.bb(color.opposite(), Pawn).0;
            let row = sq / 8;
            let in_front = match color {
                White => if row == 7 { !0u64 } else { (1u64 << ((row + 1) * 8)) - 1 },
                Black => !0u64 << (row * 8),
            };
            let kf = (sq % 8).clamp(1, 6);
            let nearest = |bb: u64| -> usize {
                if bb == 0 { 0 } else if color == White { rel_rank(63 - bb.leading_zeros() as usize) } else { rel_rank(bb.trailing_zeros() as usize) }
            };
            let mut shelter = 0i16;
            for f in kf - 1..=kf + 1 {
                let fm = FILE_MASKS[f] & in_front;
                shelter += x[extra::SHELTER_E + nearest(own_pawns & fm)] + x[extra::STORM_E + nearest(enemy_pawns & fm)];
            }
            s = s + ScorePair(shelter, 0);

            score = score + material;
            score = match color {
                White => score + s,
                Black => score - s,
            };
        }

        // Threats and passed pawn terms that need both sides' attacks
        for color in [White, Black] {
            let (ci, oi) = (color as usize, color.opposite() as usize);
            let opp = color.opposite();
            let theirs = self.color_bb(opp).0;
            let their_pieces = theirs & !self.bb(opp, Pawn).0 & !self.bb(opp, King).0;
            let undefended = !att_all[oi];
            let hanging = (their_pieces & att_all[ci] & undefended).count_ones() as i16;
            let weak_pawns = (self.bb(opp, Pawn).0 & (att_minor[ci] | att_rook[ci]) & undefended).count_ones() as i16;
            let king_threats = (king_attacks(kings[ci] as u8) & theirs & !self.bb(opp, King).0 & undefended).count_ones() as i16;
            // Safe pawn pushes (one or two squares) that would attack an enemy piece
            let own_p = self.bb(color, Pawn).0;
            let empty = !occ.0;
            let push = match color {
                White => { let p1 = (own_p >> 8) & empty; p1 | (((p1 & (0xFFu64 << 40)) >> 8) & empty) }
                Black => { let p1 = (own_p << 8) & empty; p1 | (((p1 & (0xFFu64 << 16)) << 8) & empty) }
            };
            let safe = push & !pawn_attacks_by[oi] & (att_all[ci] | !att_all[oi]);
            let push_att = match color {
                White => ((safe >> 7) & not_a) | ((safe >> 9) & not_h),
                Black => ((safe << 7) & not_h) | ((safe << 9) & not_a),
            };
            let push_threats = (push_att & their_pieces).count_ones() as i16;
            let mut t = ScorePair(
                hanging * x[extra::HANGING_E] + weak_pawns * x[extra::WEAK_PAWN_E] + king_threats * x[extra::KING_THREAT_E] + push_threats * x[extra::PUSH_THREAT_E],
                hanging * x[extra::HANGING_L] + weak_pawns * x[extra::WEAK_PAWN_L] + king_threats * x[extra::KING_THREAT_L] + push_threats * x[extra::PUSH_THREAT_L],
            );

            // Passed pawns: free stop square, safe path, rook behind
            let own_rooks = self.bb(color, Rook).0;
            for sq in Bitboard(pawns.passed[ci]).map(|sq| sq as usize) {
                let (r, front, stop) = match color {
                    White => (LOOKUP_RANK[sq], FILE_MASKS[sq] & ((1u64 << sq) - 1), sq - 8),
                    Black => (7 - LOOKUP_RANK[sq], FILE_MASKS[sq] & !((2u64 << sq).wrapping_sub(1)), sq + 8),
                };
                let stop_bb = 1u64 << stop;
                if (occ.0 | att_all[oi]) & stop_bb == 0 {
                    t = t + ScorePair(0, x[extra::PASSED_FREE_L + r]);
                }
                if (occ.0 | att_all[oi]) & front == 0 {
                    t = t + ScorePair(0, x[extra::PASSED_SAFE_L + r]);
                }
                let rear = FILE_MASKS[sq] & !front & !(1u64 << sq);
                if own_rooks & rear != 0 && hv_attacks(sq as u8, occ) & rear & own_rooks != 0 {
                    t = t + ScorePair(x[extra::ROOK_BEHIND_E], x[extra::ROOK_BEHIND_L]);
                }
            }
            score = match color {
                White => score + t,
                Black => score - t,
            };
        }

        // Bishop pair
        if self.bb(White, Bishop).pop_count() >= 2 {
            score = score + ScorePair(evaluator.bishop_pair_early(), evaluator.bishop_pair_late());
        }
        if self.bb(Black, Bishop).pop_count() >= 2 {
            score = score - ScorePair(evaluator.bishop_pair_early(), evaluator.bishop_pair_late());
        }

        let phase: f32 = {
            let p = TOTAL_PHASE - self.count_pieces(Pawn) * PAWN_PHASE
            - self.count_pieces(Knight) * KNIGHT_PHASE
            - self.count_pieces(Bishop) * BISHOP_PHASE
            - self.count_pieces(Rook) * ROOK_PHASE
            - self.count_pieces(Queen) * QUEEN_PHASE;

            ((p as f32) * 256. + ((TOTAL_PHASE as f32) / 2.)) / (TOTAL_PHASE as f32)
        };

        // Endgame scale: drawish material reduces the late score (depends only on the position)
        let late = {
            let npm = |c: Color| 3 * (self.bb(c, Knight).pop_count() + self.bb(c, Bishop).pop_count()) as i32
                + 5 * self.bb(c, Rook).pop_count() as i32 + 9 * self.bb(c, Queen).pop_count() as i32;
            let (wn, bn) = (npm(White), npm(Black));
            let (wpc, bpc) = (self.bb(White, Pawn).pop_count() as i32, self.bb(Black, Pawn).pop_count() as i32);
            let (wb, bb) = (self.bb(White, Bishop).0, self.bb(Black, Bishop).0);
            let scale = if wn == 3 && bn == 3 && wb.count_ones() == 1 && bb.count_ones() == 1
                && (wb & LIGHT_SQUARES != 0) != (bb & LIGHT_SQUARES != 0) {
                OCB_SCALE
            } else if wn + wpc > bn + bpc && wpc == 0 && wn - bn <= 3 {
                PAWNLESS_SCALE
            } else if bn + bpc > wn + wpc && bpc == 0 && bn - wn <= 3 {
                PAWNLESS_SCALE
            } else {
                64
            };
            (score.late() as i32 * scale / 64) as i16
        };
        let eval = (((score.early() as f32 * (256. - phase)) + (late as f32 * phase)) / 256.) as i16;

        let eval = if self.active_color.is_white() { eval } else { -eval };
        eval + evaluator.tempo()
    }
}

pub const EVAL_CONSTS: WeightArray = {
    let mut consts = [0; WEIGHT_COUNT];
    
    let mut i = 0;
    // material weights:
    { const_for!(a in 1..5 => {
            consts[i] = MATERIAL_WEIGHTS_EARLY[a];
            i += 1;
    }); }
    { const_for!(a in 1..5 => {
            consts[i] = MATERIAL_WEIGHTS_LATE[a];
            i += 1;
    }); }
    // pawn scores early:
    { const_for!(a in 0..64 => {
            consts[i] = PAWN_SCORES_EARLY[a];
            i += 1;
    }); }
    // pawn scores late:
    { const_for!(a in 0..64 => {
            consts[i] = PAWN_SCORES_LATE[a];
            i += 1;
    }); }
    // knight scores early:
    { const_for!(a in 0..64 => {
            consts[i] = KNIGHT_SCORES_EARLY[a];
            i += 1;
    }); }
    // knight scores late:
    { const_for!(a in 0..64 => {
            consts[i] = KNIGHT_SCORES_LATE[a];
            i += 1;
    }); }
    // bishop scores early:
    { const_for!(a in 0..64 => {
            consts[i] = BISHOP_SCORES_EARLY[a];
            i += 1;
    }); }
    // bishop scores late:
    { const_for!(a in 0..64 => {
            consts[i] = BISHOP_SCORES_LATE[a];
            i += 1;
    }); }
    // rook scores early:
    { const_for!(a in 0..64 => {
            consts[i] = ROOK_SCORES_EARLY[a];
            i += 1;
    }); }
    // rook scores late:
    { const_for!(a in 0..64 => {
            consts[i] = ROOK_SCORES_LATE[a];
            i += 1;
    }); }
    // queen scores early:
    { const_for!(a in 0..64 => {
            consts[i] = QUEEN_SCORES_EARLY[a];
            i += 1;
    }); }
    // queen scores late:
    { const_for!(a in 0..64 => {
            consts[i] = QUEEN_SCORES_LATE[a];
            i += 1;
    }); }
    // king scores early:
    { const_for!(a in 0..64 => {
            consts[i] = KING_SCORES_EARLY[a];
            i += 1;
    }); }
    // king scores late:
    { const_for!(a in 0..64 => {
            consts[i] = KING_SCORES_LATE[a];
            i += 1;
    }); }
    // stacked pawn penalty:
    consts[i] = STACKED_PAWN_PENALTY;
    i += 1;
    // isolated pawn penalty:
    consts[i] = ISOLATED_PAWN_PENALTY;
    i += 1;
    // passed pawn bonus:
    { const_for!(a in 0..8 => {
            consts[i] = PASSED_PAWN_BONUS[a];
            i += 1;
    }); }
    // semi open file bonus:
    consts[i] = SEMI_OPEN_FILE_BONUS;
    i += 1;
    // open file bonus:
    consts[i] = OPEN_FILE_BONUS;
    i += 1;

    // early protected king bonus:
    consts[i] = PROTECTED_KING_BONUS_EARLY;
    i += 1;
    // early knight mobility bonus:
    consts[i] = KNIGHT_MOBILITY_BONUS_EARLY;
    i += 1;
    // early bishop mobility bonus:
    consts[i] = BISHOP_MOBILITY_BONUS_EARLY;
    i += 1;
    // early rook mobility bonus:
    consts[i] = ROOK_MOBILITY_BONUS_EARLY;
    i += 1;
    // early queen mobility bonus:
    consts[i] = QUEEN_MOBILITY_BONUS_EARLY;
    i += 1;

    // late protected king bonus:
    consts[i] = PROTECTED_KING_BONUS_LATE;
    i += 1;
    // late knight mobility bonus:
    consts[i] = KNIGHT_MOBILITY_BONUS_LATE;
    i += 1;
    // late bishop mobility bonus:
    consts[i] = BISHOP_MOBILITY_BONUS_LATE;
    i += 1;
    // late rook mobility bonus:
    consts[i] = ROOK_MOBILITY_BONUS_LATE;
    i += 1;
    // late queen mobility bonus:
    consts[i] = QUEEN_MOBILITY_BONUS_LATE;
    i += 1;
    consts[i] = BISHOP_PAIR_EARLY;
    i += 1;
    consts[i] = BISHOP_PAIR_LATE;
    i += 1;
    consts[i] = TEMPO;
    i += 1;
    { const_for!(a in 0..4 => { consts[i] = KING_ATTACK_EARLY[a]; i += 1; }); }
    { const_for!(a in 0..4 => { consts[i] = KING_ATTACK_LATE[a]; i += 1; }); }
    { const_for!(a in 0..8 => { consts[i] = PASSED_PAWN_LATE[a]; i += 1; }); }
    { const_for!(a in 0..4 => { consts[i] = PAWN_THREAT_EARLY[a]; i += 1; }); }
    { const_for!(a in 0..4 => { consts[i] = PAWN_THREAT_LATE[a]; i += 1; }); }
    consts[i] = SUPPORTED_PAWN_EARLY; i += 1;
    consts[i] = SUPPORTED_PAWN_LATE; i += 1;
    consts[i] = PAWN_SHIELD_EARLY; i += 1;
    consts[i] = PAWN_SHIELD_LATE; i += 1;
    consts[i] = ROOK_SEVENTH_EARLY; i += 1;
    consts[i] = ROOK_SEVENTH_LATE; i += 1;
    { const_for!(a in 0..EXTRA_COUNT => { consts[i] = EVAL_EXTRA[a]; i += 1; }); }
    let _ = i;

    consts
};

const fn generate_isolated_pawn_masks() -> [u64; 64] {
    let mut masks = [0; 64];
    
    const_for!(rank in 0..8 => {
        const_for!(file in 0..8 => {
            if file > 0 {
                masks[rank*8+file] |= FILE_MASKS[file - 1];
            }

            if file < 7 {
                masks[rank*8+file] |= FILE_MASKS[file + 1];
            }
        })
    });

    masks
}

const fn generate_passed_pawn_masks(white: bool) -> [u64; 64] {
    let mut masks = [0; 64];

    const_for!(rank in 0..8 => {
        const_for!(file in 0..8 => {
            let range = if white { 0..rank } else { rank+1..8 };
            const_for!(r in range => {
                masks[rank*8+file] |= 1 << (r*8+file);

                if file > 0 {
                    masks[rank*8+file] |= 1 << (r*8+file-1);
                }

                if file < 7 {
                    masks[rank*8+file] |= 1 << (r*8+file+1);
                }
            })
        })
    });

    masks
}
#[cfg(test)]
mod tests {
    use super::*;

    /// The same position with colors swapped (ranks mirrored, side to move flipped)
    fn flip_fen(fen: &str) -> String {
        let parts: Vec<&str> = fen.split_whitespace().collect();
        let swap = |c: char| if c.is_ascii_uppercase() { c.to_ascii_lowercase() } else { c.to_ascii_uppercase() };
        let board: Vec<String> = parts[0].split('/').rev().map(|r| r.chars().map(swap).collect()).collect();
        let stm = if parts[1] == "w" { "b" } else { "w" };
        let castling: String = if parts[2] == "-" { "-".into() } else {
            let mut c: Vec<char> = parts[2].chars().map(swap).collect();
            c.sort_by_key(|&ch| "KQkq".find(ch).unwrap());
            c.into_iter().collect()
        };
        let ep = if parts[3] == "-" { "-".to_string() } else {
            let b = parts[3].as_bytes();
            format!("{}{}", b[0] as char, (b'1' + b'8' - b[1]) as char)
        };
        format!("{} {stm} {castling} {ep} {}", board.join("/"), parts[4..].join(" "))
    }

    #[test]
    fn evaluation_is_color_symmetric() {
        let fens = [
            "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1",
            "r1bq1rk1/pp2ppbp/2np1np1/8/3NP3/2N1BP2/PPPQ2PP/R3KB1R w KQ - 3 9",
            "8/5pk1/6p1/1p1P4/1P3P2/6P1/5K2/2b1B3 b - - 0 40",
            "2r3k1/1p3ppp/p3p3/3pP3/P2P1P2/1P1R2P1/5K1P/8 w - - 1 30",
            "8/8/4k3/8/2R5/8/3b4/4K3 w - - 0 60",
            "r4rk1/1b2qppp/p1n1p3/1pb1P3/5B2/P1NB1N2/1PP2PPP/R2Q1RK1 b - - 2 14",
            "6k1/5p2/6pP/3pP3/3P4/8/5PK1/8 w - - 0 45",
        ];
        for fen in fens {
            let a = Position::from_fen(fen).unwrap().evaluate(CONST_EVALUATOR);
            let flipped = flip_fen(fen);
            let b = Position::from_fen(&flipped).unwrap().evaluate(CONST_EVALUATOR);
            assert_eq!(a, b, "{fen} vs {flipped}");
        }
    }
}
