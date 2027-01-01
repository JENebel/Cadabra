use super::*;

/// The arguments provided in go command
#[derive(Copy, Clone)]
pub struct SearchArgs {
    pub max_depth: u8,
    /// Hard limit: the search is stopped when this is exceeded
    pub time_target: u128,
    /// TmMode 1: no new iteration after this, scaled by best move stability (INF = off)
    pub soft_target: u128,
    pub max_nodes: u128,
    pub ponder: bool,
    /// Extra time from the opponent-clock rule, in percent of the base (0 when it does not apply)
    pub opp_bonus: u128,
    /// go infinite: answer only after stop, even when the search ends by itself
    pub infinite: bool,
    /// Use the Syzygy tables (when loaded); datagen turns them off to search tablebase positions normally
    pub tablebases: bool,
}

const INF: u128 = 3155692597470; // 100 years in milliseconds, aka Infinite
/// Time targets at or above this mean "no limit"
pub const INFINITE_TIME: u128 = INF;

impl SearchArgs {
    pub fn new_simple_depth(depth: u8) -> Self {
        Self::new(Some(depth), false, false, None, None, None, None, None, None).unwrap()
    }

    pub fn new_simple_move_time(move_time: u128) -> Self {
        Self::new(None, false, false, None, None, None, None, Some(move_time), None).unwrap()
    }

    pub fn new_simple_time_left(time_left: u128) -> Self {
        Self::new(None, false, false, Some(time_left), None, None, None, None, None).unwrap()
    }

    pub fn new(max_depth: Option<u8>, 
               ponder: bool, 
               infinite: bool, 
               time_left: Option<u128>, 
               increment: Option<u128>, 
               movestogo: Option<u8>, 
               nodes: Option<u128>, 
               movetime: Option<u128>,
               opp_time: Option<u128>
            ) -> Result<Self, String> {
        let mut soft_target = INF;
        let mut opp_bonus = 0;
        let time_target = if let Some(movetime) = movetime { // Fixed time search
            // Keep a buffer for overhead, but never underflow on short move times
            movetime.saturating_sub((movetime / 10).min(250)).max(1)
        } else if infinite || max_depth.is_some() || (nodes.is_some() && time_left.is_none()) { // No time limit
            INF
        } else if let Some(time_left) = time_left { // Time control search
            let inc = increment.unwrap_or(0);
            let moves_to_go = movestogo.unwrap_or(TM_MTG.get() as u8).max(1) as u128;

            // The increment is only added after the move, so never plan beyond what is on the clock.
            // MoveOverhead covers GUI and process latency.
            let overhead = (MOVE_OVERHEAD.get() as u128).min(time_left / 4);
            // Every later move costs the overhead again, and without (enough) increment nothing pays
            // it back: keep it for the moves still to come, or a long game without increment runs the
            // clock down to where even the fastest moves flag (lost on time at +0.9 after 154 moves of
            // 3+0). Below the reserve the engine plays its fastest moves. With an increment of at least
            // MoveOverhead nothing changes.
            let reserve = (MOVE_OVERHEAD.get() as u128).saturating_sub(inc) * moves_to_go;
            let usable = time_left.saturating_sub(overhead + reserve).max(1);

            // Largest share of the clock one move may take. With a repeating control (movestogo)
            // the clock is refilled soon, so the last moves before the control may use more.
            let max_pct: u128 = match movestogo {
                Some(1) => 80,
                Some(2) => 55,
                Some(3) => 40,
                _ => TM_MAX_PCT.get() as u128,
            };
            let cap = (usable * max_pct / 100).max(1);

            // Soft target per move, with room to extend up to TmHard% of it when unstable
            let base = usable / moves_to_go + inc * 3 / 4;
            // More time when we have much more on the clock than the opponent: +TmOppMul% of the
            // ratio above TmOppFrom%, at most +TmOppMax%
            let base = match opp_time {
                Some(opp) if opp > 0 => {
                    let ratio = time_left * 100 / opp;
                    let bonus = (ratio.saturating_sub(TM_OPP_FROM.get() as u128) * TM_OPP_MUL.get() as u128 / 100)
                        .min(TM_OPP_MAX.get() as u128);
                    opp_bonus = bonus;
                    base * (100 + bonus) / 100
                }
                _ => base,
            };
            let hard = (base * TM_HARD.get() as u128 / 100).min(cap).max(1);
            soft_target = base.min(hard);
            hard
        } else {
            // No limit given (a bare "go", or "go ponder" without clocks): search until stop, as for infinite
            INF
        };
        let infinite = infinite || (time_target == INF && max_depth.is_none() && nodes.is_none());

        Ok(Self {
            max_depth: max_depth.unwrap_or(MAX_DEPTH),
            time_target,
            soft_target,
            max_nodes: nodes.unwrap_or(u128::MAX),
            ponder,
            opp_bonus,
            infinite,
            tablebases: true,
        })
    }
}