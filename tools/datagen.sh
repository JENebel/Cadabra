#!/bin/bash
# Self-play training data: Cadabra plays itself at a fixed node count from random book openings.
# The PGN keeps every move's search score and depth in its comments ({+0.35/12 ...}), and
# `tuner extract` turns it into quiet positions labelled with the game result.
#
# Usage: tools/datagen.sh <cadabra binary> <out.pgn> [game pairs, default 25000] [nodes per move, default 20000]
#   FASTCHESS  path to the fastchess binary (default: fastchess on PATH)
#   BOOK       opening book in PGN format (required), e.g. 8moves_v3.pgn
#   CONC       concurrent games (default: number of cores - 1)
#
# Example (50 000 games, about 6M positions after extraction):
#   BOOK=8moves_v3.pgn tools/datagen.sh target/release/cadabra data/games.pgn
#   cargo run --release -p tuner -- extract data/games.fen data/games.pgn
set -euo pipefail
ENGINE="$(realpath "$1")"; OUT=$2; PAIRS=${3:-25000}; NODES=${4:-20000}
FASTCHESS=${FASTCHESS:-fastchess}
: "${BOOK:?Set BOOK to an opening book (PGN)}"
CONC=${CONC:-$(( $(nproc) - 1 ))}

"$FASTCHESS" \
  -engine cmd="$ENGINE" name=a option.Hash=16 \
  -engine cmd="$ENGINE" name=b option.Hash=16 \
  -each tc=inf nodes="$NODES" \
  -openings file="$BOOK" format=pgn order=random -srand "$RANDOM" \
  -rounds "$PAIRS" -games 2 -repeat -concurrency "$CONC" \
  -draw movenumber=40 movecount=8 score=10 -resign movecount=3 score=1000 twosided=true \
  -ratinginterval 5000 -pgnout file="$OUT" -log file="$OUT.log" level=warn
