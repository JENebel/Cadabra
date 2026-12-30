#!/bin/bash
# CCRL Blitz-style gauntlet: Cadabra against the engines listed in engines.conf, at 2'+1", 1 thread,
# ponder off and the same hash for all engines (CCRL Blitz uses 128 or 256 MB).
# Usage: tools/ccrl/run.sh <cadabra binary> [rounds per opponent, default 50 => 100 games each] [hash MB, default 256]
# Extra Cadabra UCI options: CADABRA_OPTIONS="EvalFile=/path/net.nnue" (space separated name=value)
# Engines, book and fastchess are expected in tools/ccrl (see README.md, not in git).
# Optional live view in Abra: ABRA=https://... (off when unset), ABRA_NAME (any text up to 80 characters,
# default ccrl-<timestamp>),
# SPECTATE (default ~/Projects/chessplatform/tools/spectate.sh). Reference engines keep their
# engines.conf ratings there; Cadabra gets one from its results.
set -euo pipefail
D="$(cd "$(dirname "$0")" && pwd)"
ENGINE="$(realpath "$1")"; ROUNDS=${2:-50}; HASH=${3:-256}
CONF="$D/engines.conf"
OUT="$D/results/ccrl_$(date +%Y%m%d_%H%M)"
mkdir -p "$D/results"
[ -f "$CONF" ] || { echo "No $CONF: copy engines.conf.example and list the opponents" >&2; exit 1; }

trim() { local s="$1"; s="${s#"${s%%[![:space:]]*}"}"; echo "${s%"${s##*[![:space:]]}"}"; }

# One -engine argument group per line of engines.conf
OPPONENTS=()
while IFS='|' read -r name rating cmd options; do
    name="$(trim "$name")"
    [ -z "$name" ] || [[ "$name" == \#* ]] && continue
    cmd="$(trim "$cmd")"
    [[ "$cmd" == /* ]] || cmd="$D/$cmd"
    [ -x "$cmd" ] || { echo "Engine $name: $cmd is not executable" >&2; exit 1; }
    OPPONENTS+=(-engine "cmd=$cmd" "name=$name" "option.Hash=$HASH")
    for o in $options; do OPPONENTS+=("option.$o"); done
done < "$CONF"
[ ${#OPPONENTS[@]} -gt 0 ] || { echo "No engines in $CONF" >&2; exit 1; }
CADABRA=(-engine "cmd=$ENGINE" name=Cadabra "option.Hash=$HASH")

# fastchess writes JSON events to spectate.sh, which sends them on; a slow or missing Abra never
# delays or stops the match (fastchess ignores a broken pipe)
# Optional tablebase adjudication: SYZYGY = Syzygy folder(s), ':'-separated (5 pieces or fewer)
TB=()
[ -n "${SYZYGY:-}" ] && TB=(-tb "$SYZYGY" -tbpieces 5)
EVENTS=()
SPECTATE=${SPECTATE:-$HOME/Projects/chessplatform/tools/spectate.sh}
if [ -n "${ABRA:-}" ] && [ -x "$SPECTATE" ]; then
    ABRA_NAME=${ABRA_NAME:-ccrl-$(date +%Y%m%d-%H%M)}
    exec {EVENTS_FD}> >(exec "$SPECTATE" --ratings "$CONF" "$ABRA" "$ABRA_NAME" >/dev/null)
    EVENTS=(-events "file=/dev/fd/$EVENTS_FD" info=true interval=1000)
fi
for o in ${CADABRA_OPTIONS:-}; do CADABRA+=("option.$o"); done

# Cadabra is started directly: a wrapper redirecting its stderr to a file made fastchess abort at
# tournament start ("Engine didn't respond to uciok"); a closed stderr pipe looks like an exit.
# Retry if fastchess aborts at startup before any game finishes.
for attempt in 1 2 3 4 5; do
"$D/fastchess" \
 "${CADABRA[@]}" \
 "${OPPONENTS[@]}" \
 -each tc=120+1 -openings file="$D/8moves_v3.pgn" format=pgn order=random \
 -tournament gauntlet -seeds 1 -rounds "$ROUNDS" -games 2 -repeat -concurrency $(( $(nproc) - 1 )) -recover \
 -resign movecount=3 score=1000 twosided=true "${TB[@]}" \
 -ratinginterval 20 -pgnout file="$OUT.pgn" -log file="$OUT.log" level=warn "${EVENTS[@]}" | tee -a "$OUT.out" || true
grep -q "startup failure" "$OUT.out" && ! grep -q "^Finished game" "$OUT.out" || break
echo "Startup failure, retrying ($attempt)" | tee -a "$OUT.out"
sleep 5
done
echo "Rating: $D/rating.py $OUT.pgn"
