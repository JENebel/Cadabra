#!/bin/bash
# SPRT test of a new engine build against a baseline with fastchess.
#
# Usage: tools/sprt.sh <new_engine> <base_engine> [elo0] [elo1] [-- extra fastchess args]
#   FASTCHESS  path to the fastchess binary (default: fastchess on PATH)
#   BOOK       opening book in PGN format (required)
#   CONC       concurrent games (default: number of cores - 1)
#   TC         time control (default: 5+0.05)
#   OUT        output prefix (default: sprt_<timestamp>)
#   ABRA       optional: Abra's address (https://...) to show the match live there; off when unset
#   ABRA_NAME  title on Abra (any text up to 80 characters; default sprt-<timestamp>).
#              Say what is tested, against what and at which time control.
#   ABRA_ARGS  extra spectate.sh options, e.g. "--rating base=3468"
#   SPECTATE   spectate.sh from the Abra project (default ~/Projects/chessplatform/tools/spectate.sh)
#   SYZYGY     optional: Syzygy table folder(s), ':'-separated; games end as soon as a position
#              with 5 pieces or fewer is in the tables (saves time in long endgames). The engines
#              themselves use tables only when given SyzygyPath, e.g. -- -each option.SyzygyPath=...
#
# Example:
#   cp target/release/cadabra /tmp/base   # before the change
#   cargo build -r && BOOK=8moves_v3.pgn tools/sprt.sh target/release/cadabra /tmp/base
# Bounds are normalized Elo (nElo); elo0=0 elo1=5 is a typical gainer test,
# elo0=-5 elo1=0 a non-regression test for simplifications.
set -euo pipefail
NEW=$1; BASE=$2; ELO0=${3:-0}; ELO1=${4:-5}
shift $(( $# < 4 ? $# : 4 ))
[ "${1:-}" = "--" ] && shift
FASTCHESS=${FASTCHESS:-fastchess}
: "${BOOK:?Set BOOK to an opening book (PGN)}"
CONC=${CONC:-$(( $(nproc) - 1 ))}
TC=${TC:-5+0.05}
OUT=${OUT:-sprt_$(date +%Y%m%d_%H%M%S)}

# Optional live view in Abra: fastchess writes JSON events to spectate.sh, which sends them on.
# fastchess ignores a broken pipe, so the match goes on if Abra is slow or unreachable.
# When resuming with -config file=..., -events must be given again (it is not saved there).
TB=()
[ -n "${SYZYGY:-}" ] && TB=(-tb "$SYZYGY" -tbpieces 5)
EVENTS=()
SPECTATE=${SPECTATE:-$HOME/Projects/chessplatform/tools/spectate.sh}
if [ -n "${ABRA:-}" ] && [ -x "$SPECTATE" ]; then
    ABRA_NAME=${ABRA_NAME:-sprt-$(date +%Y%m%d-%H%M%S)}
    # shellcheck disable=SC2086 # ABRA_ARGS is a list of options
    exec {EVENTS_FD}> >(exec "$SPECTATE" --sprt "$ELO0 $ELO1" ${ABRA_ARGS:-} "$ABRA" "$ABRA_NAME" >/dev/null)
    EVENTS=(-events "file=/dev/fd/$EVENTS_FD" info=true interval=1000)
fi

"$FASTCHESS" \
  -engine cmd="$NEW" name=new \
  -engine cmd="$BASE" name=base \
  -each tc="$TC" \
  -openings file="$BOOK" format=pgn order=random \
  -rounds 50000 -games 2 -repeat -concurrency "$CONC" \
  -sprt elo0="$ELO0" elo1="$ELO1" alpha=0.05 beta=0.05 \
  -draw movenumber=40 movecount=8 score=10 \
  -resign movecount=3 score=600 twosided=true "${TB[@]}" \
  -ratinginterval 100 \
  -pgnout file="$OUT.pgn" "${EVENTS[@]}" "$@" | tee "$OUT.log" | grep --line-buffered -E "^(Results|Elo|LLR|SPRT|Ptnml|Games|Finished match)|H0|H1"
