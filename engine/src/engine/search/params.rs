//! Search parameters.
//!
//! In a normal build they are compile-time constants (the compiler folds them). With the `tune`
//! feature they become UCI spin options that can change at runtime (a relaxed atomic load to read),
//! for SPSA tuning. MoveOverhead is always a UCI option.

use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

/// A UCI spin option whose value can change at runtime
pub struct Param {
    pub name: &'static str,
    pub default: i32,
    pub min: i32,
    pub max: i32,
    value: AtomicI32,
}

impl Param {
    #[allow(dead_code)]
    const fn new(name: &'static str, default: i32, min: i32, max: i32) -> Self {
        Self { name, default, min, max, value: AtomicI32::new(default) }
    }

    #[inline(always)]
    pub fn get(&self) -> i32 {
        self.value.load(Relaxed)
    }

    pub fn set(&self, v: i32) {
        self.value.store(v.clamp(self.min, self.max), Relaxed)
    }
}

/// A search parameter fixed at its default (builds without the `tune` feature)
#[cfg(not(feature = "tune"))]
pub struct FixedParam {
    pub default: i32,
}

#[cfg(not(feature = "tune"))]
impl FixedParam {
    #[inline(always)]
    pub const fn get(&self) -> i32 {
        self.default
    }
}

/// `tunable`: search parameters (UCI options only with the `tune` feature).
/// `runtime`: options a user or rating list may need to set (always UCI options).
macro_rules! params {
    (tunable { $($id:ident = ($name:literal, $def:expr, $min:expr, $max:expr);)* }
     runtime { $($rid:ident = ($rname:literal, $rdef:expr, $rmin:expr, $rmax:expr);)* }) => {
        $(
            #[cfg(feature = "tune")]
            pub static $id: Param = Param::new($name, $def, $min, $max);
            #[cfg(not(feature = "tune"))]
            pub const $id: FixedParam = FixedParam { default: $def };
        )*
        $(pub static $rid: Param = Param::new($rname, $rdef, $rmin, $rmax);)*

        /// The parameters offered as UCI options
        #[cfg(feature = "tune")]
        pub static ALL_PARAMS: &[&Param] = &[$(&$id,)* $(&$rid),*];
        #[cfg(not(feature = "tune"))]
        pub static ALL_PARAMS: &[&Param] = &[$(&$rid),*];
    };
}

params! {
tunable {
    // Late move reductions for quiet moves: 1 ply, 2 from move LmrMoves2 on, adjusted by history
    LMR_MIN_MOVES     = ("LmrMinMoves", 4, 1, 20);
    LMR_MOVES2        = ("LmrMoves2", 6, 1, 40);
    // Change the reduction by -history/LmrHistDiv, up to 2 plies either way (0 = off)
    LMR_HIST_DIV      = ("LmrHistDiv", 7894, 0, 30000);

    // Null move pruning: R = NmpBase + depth / NmpDepthDiv + (static eval - beta) / NmpEvalDiv (at most 3)
    NMP_BASE          = ("NmpBase", 1, 1, 5);
    NMP_DEPTH_DIV     = ("NmpDepthDiv", 2, 0, 12);
    NMP_EVAL_DIV      = ("NmpEvalDiv", 197, 0, 1000);

    // Reverse futility pruning: margin RfpMargin per ply (one ply less when improving) up to RfpMaxDepth
    RFP_MARGIN        = ("RfpMargin", 75, 10, 400);
    RFP_MAX_DEPTH     = ("RfpMaxDepth", 6, 1, 12);

    // Futility pruning of quiet moves: skip if eval + FpMargin*depth <= alpha
    FP_MARGIN         = ("FpMargin", 100, 0, 500);
    FP_MAX_DEPTH      = ("FpMaxDepth", 4, 1, 8);

    // Late move pruning: skip quiets after LmpBase + depth^2 moves (halved when not improving)
    LMP_BASE          = ("LmpBase", 2, 0, 20);
    LMP_MAX_DEPTH     = ("LmpMaxDepth", 4, 1, 8);

    // Internal iterative reduction: one ply less without a TT move from this depth
    IIR_DEPTH         = ("IirDepth", 5, 1, 10);

    // Aspiration window half-width in cp
    ASP_WINDOW        = ("AspWindow", 26, 5, 200);

    // Quiescence delta pruning: skip captures where eval + victim + margin <= alpha
    QS_DELTA          = ("QsDelta", 214, 0, 1000);

    // History bonus per ply of depth, and its maximum
    HIST_BONUS_MUL    = ("HistBonusMul", 152, 10, 1000);
    HIST_BONUS_MAX    = ("HistBonusMax", 1462, 100, 8000);

    // SEE pruning at depth <= SeePruneDepth: skip quiets losing more than SeeQuiet*depth and
    // captures losing more than SeeCapture*depth
    SEE_PRUNE_DEPTH   = ("SeePruneDepth", 7, 0, 12);
    SEE_QUIET         = ("SeeQuiet", 56, 0, 300);
    SEE_CAPTURE       = ("SeeCapture", 92, 0, 400);

    // Singular extensions from this depth; singular margin SingularMul*depth/16
    SINGULAR_DEPTH    = ("SingularDepth", 8, 1, 16);
    SINGULAR_MUL      = ("SingularMul", 27, 4, 128);

    // ProbCut from this depth: a capture that beats beta + ProbcutMargin in a reduced search cuts the node
    PROBCUT_DEPTH     = ("ProbcutDepth", 5, 1, 12);
    PROBCUT_MARGIN    = ("ProbcutMargin", 201, 50, 800);
    // Static eval scaled by (FiftyScale - half-move clock) / FiftyScale; 0 disables
    FIFTY_SCALE       = ("FiftyScale", 200, 0, 1000);
    // Endgame scaling (%): pure opposite-coloured bishops; stronger side without pawns, at most a minor up
    OCB_SCALE         = ("OcbScale", 100, 0, 100);
    NO_PAWN_SCALE     = ("NoPawnScale", 100, 0, 100);

    // Time management: moves-to-go when the GUI gives none; soft target scaled by best-move
    // stability, hard limit TmHard% of it, never more than TmMaxPct% of the remaining time
    TM_MTG            = ("TmMtg", 30, 10, 60);
    TM_HARD           = ("TmHard", 300, 100, 1000);
    // Stop after TmStop% of the stability-scaled soft target (stable best move: 75% of it)
    TM_STOP           = ("TmStop", 100, 20, 200);
    // Opponent's clock: +TmOppMul% of (our time / their time - TmOppFrom%), at most +TmOppMax%
    TM_OPP_FROM       = ("TmOppFrom", 120, 100, 400);
    TM_OPP_MUL        = ("TmOppMul", 50, 0, 200);
    TM_OPP_MAX        = ("TmOppMax", 60, 0, 100);
    // QuickWin option (off by default): after QuickWinMoves searches in a row at or above its score,
    // the soft target is QuickWinPct% at that score, falling to QuickWinMinPct% at QuickWinFull cp and
    // above (mates too), while the score stays there, but never below QuickWinFloor ms. Saves clock in
    // won games, mostly at longer time controls.
    QUICK_WIN_MOVES   = ("QuickWinMoves", 3, 1, 20);
    QUICK_WIN_PCT     = ("QuickWinPct", 50, 10, 100);
    QUICK_WIN_MIN_PCT = ("QuickWinMinPct", 10, 5, 100);
    QUICK_WIN_FLOOR   = ("QuickWinFloor", 2000, 0, 60000);
    QUICK_WIN_FULL    = ("QuickWinFull", 2000, 100, 30000);
    // After a ponderhit, count this % of the pondering time as already used (at most the soft target)
    TM_PONDER_CREDIT  = ("TmPonderCredit", 50, 0, 100);
    TM_MAX_PCT        = ("TmMaxPct", 25, 5, 80);
    // Don't start a new iteration after this % of the time target has passed
    TM_SOFT           = ("TmSoft", 60, 1, 100);
}
runtime {
    // Milliseconds kept in reserve per move for GUI and process latency
    MOVE_OVERHEAD     = ("MoveOverhead", 30, 0, 5000);
}
}

pub fn find_param(name: &str) -> Option<&'static Param> {
    ALL_PARAMS.iter().copied().find(|p| p.name.eq_ignore_ascii_case(name))
}
