# CCRL Blitz-style gauntlet

Estimates Cadabra's [CCRL Blitz](https://computerchess.org.uk/ccrl/404/) rating by playing it
against engines with known CCRL Blitz ratings under CCRL Blitz conditions: 2'+1", 1 thread,
ponder off, the same hash for all engines (128 or 256 MB).

## Setup

Nothing here but the scripts is committed; put these in this folder:

- `fastchess`: the [fastchess](https://github.com/Disservin/fastchess) binary
- `8moves_v3.pgn`: the opening book
- `engines/`: the opponents' binaries
- `engines.conf`: the opponents, one per line as `name | CCRL rating | binary | UCI options`
  (see [engines.conf.example](engines.conf.example)); any number of engines

Choose opponents rated around Cadabra's expected strength, ideally some above and some below:
games against an engine that loses (or wins) almost everything carry little information. Paths
must not contain spaces (fastchess can't start such engines), and Cadabra must be started
directly, not through a wrapper script that redirects its stderr (fastchess then aborts at
startup with "Engine didn't respond to uciok").

## Usage

```
tools/ccrl/run.sh <cadabra binary> [rounds per opponent, default 50] [hash MB, default 256]
tools/ccrl/rating.py tools/ccrl/results/ccrl_<timestamp>.pgn [--confidence 95]
```

Extra UCI options for Cadabra (e.g. a network file) go in `CADABRA_OPTIONS`, space separated:
`CADABRA_OPTIONS="EvalFile=/path/net.nnue" tools/ccrl/run.sh ...`

`run.sh` plays a gauntlet (each round is a game pair with colors reversed) and writes the PGN,
log and output to `results/`. `rating.py` computes the maximum-likelihood rating against the
opponents' ratings, with an interval at the given confidence level (e.g. 95, 97.5 or 99), and
each opponent's score and performance. Games lost by an engine failure (illegal move, time
forfeit, disconnect) are left out.

A higher confidence level gives a wider interval for the same games (about 1.15x at 97.5% and
1.3x at 99% compared to 95%). To narrow the interval, play more games (its width shrinks with
the square root of the number of games) or use opponents closer in strength.
