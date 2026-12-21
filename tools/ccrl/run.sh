#!/bin/bash
# CCRL Blitz-style gauntlet: Cadabra vs CCRL-rated engines at 2'+1", 1 thread, the same hash for all
# engines (CCRL Blitz uses 128 or 256 MB).
# Usage: tools/ccrl/run.sh <cadabra binary> [rounds per opponent, default 50 => 100 games each] [hash MB, default 256]
# Engines, book and fastchess are expected in tools/ccrl (see README.md, not in git).
set -euo pipefail
D="$(cd "$(dirname "$0")" && pwd)"
ENGINE="$(realpath "$1")"; ROUNDS=${2:-50}; HASH=${3:-256}
OUT="$D/results/ccrl_$(date +%Y%m%d_%H%M)"

# Cadabra is started directly: a wrapper redirecting its stderr to a file made fastchess abort at
# tournament start ("Engine didn't respond to uciok"); a closed stderr pipe looks like an exit.
# Retry if fastchess aborts at startup before any game finishes.
for attempt in 1 2 3 4 5; do
"$D/fastchess" \
 -engine cmd="$ENGINE" name=Cadabra option.Hash=$HASH \
 -engine cmd="$D/engines/axolotl-1.9" name=Axolotl_1.9 option.Hash=$HASH option.Threads=1 \
 -engine cmd="$D/engines/barbarossa-0.8.0" name=Barbarossa_0.8.0 option.Hash=$HASH \
 -engine cmd="$D/engines/dumb-2.3" name=Dumb_2.3 option.Hash=$HASH \
 -engine cmd="$D/engines/stash-27.0" name=Stash_27.0 option.Hash=$HASH option.Threads=1 \
 -each tc=120+1 -openings file="$D/8moves_v3.pgn" format=pgn order=random \
 -tournament gauntlet -seeds 1 -rounds "$ROUNDS" -games 2 -repeat -concurrency $(( $(nproc) - 1 )) -recover \
 -resign movecount=3 score=1000 twosided=true \
 -ratinginterval 20 -pgnout file="$OUT.pgn" -log file="$OUT.log" level=warn | tee -a "$OUT.out" || true
grep -q "startup failure" "$OUT.out" && ! grep -q "^Finished game" "$OUT.out" || break
echo "Startup failure, retrying ($attempt)" | tee -a "$OUT.out"
sleep 5
done
