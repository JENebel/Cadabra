# Cadabra

Cadabra is a chess engine writen entirely in rust, and is the successor to my first engine [JENCE](https://github.com/PQNebel/JENChessEngine).

If you are lucky, Cadabra is online on [Lichess](https://lichess.org/@/CadabraBot).

Cadabra is tested and listed on [CCRL](http://ccrl.chessdom.com/ccrl/404/). Thanks to the CCRL team!

ELO strength history:
| Version | CCRL Blitz | Lichess |
|---------|------------|---------|
| 1.0     | 1444       |         |
| 2.0     | 1970       | ≈ 2150  |

Version 3.0 was developed with AI assistance: the changes since 2.1 were written by Claude
(Anthropic's AI model, through Claude Code), and the commits that contain them are authored as such.

# Usage

The engine is designed to be used with a UCI compliant GUI. This program does not provide one. GUIs I have used for testing are Arena, CuteChess and Lucas Chess, but many others are available.

For the best results, compile it yourself. Cadabra needs a nightly rust toolchain (selected automatically by `rust-toolchain.toml`) and a CPU with BMI2, as it is compiled for the host CPU. Run the following command in the folder

    cargo build --release

The resulting binary will then be located in Cadabra/target/release/

# Commands

The engine supports the [UCI protocol](https://backscattering.de/chess/uci/), including pondering, as well as these additional commands:

    d                 Pretty prints the current position.

    fen               Prints the Forsynth Edwards Notation(FEN) for the current position.

    x                 Quits the engine. Equivalent to the UCI 'quit' command.

    move [move]       Make a move on the current position.
                      The move must be legal, and should be formatted in UCI format, eg. a2a4 or b7b8q.

    eval              Print the static evaluation of the current position in centipawns:
                      the handcrafted one, and the network's if a network is in use.

    zobrist           Print the zobrist hash of the current position.

    perft [depth]     Perform a perft test to the desired depth.

    bench [save?]     Benchmark the engine. Performs a benchmark of perft and search performance.
                      If 'save' is appended, it saves the results for use as a baseline.
                      Future runs will then be compared to this result.
                      The preffered way is to run with the 'bench' argument instead to reduce vaiables.
  
    legal             Lists all legal moves on the current position.
  
    threefold         Prints true if in a threefold repetition stalemate, otherwise prints false.

    insufficient      Prints true if in an insufficient material draw, otherwise prints false.
  
    cleartt           Clears the internal transposition table manually.

    fillrate          Displays the current fill rate of transposition table in percentage.


<a id="options"></a>

# UCI options

These options are available through the GUI used, or can be manually changed if run in CLI.
  - Hash: hash table size in MB, default 256
    - "setoption name Hash value 128"
  - Threads: search threads (Lazy SMP), default 1
    - "setoption name Threads value 4"
  - Ponder: think on the opponent's time (go ponder / ponderhit), default false
  - MoveOverhead: milliseconds kept in reserve per move for GUI and network latency, default 30
  - Clear Hash: clears the internal hash table
    - "setoption name Clear Hash"
  - EvalFile: the evaluation. The default is the neural network embedded in the binary
    (gen2-512-ob8.nnue: 512 hidden neurons, 8 output buckets by piece count;
    in [engine/nets](engine/nets)); a path loads another network file made by the
    [trainer](trainer) with the same hidden layer size as the build; "hce" selects the
    handcrafted evaluation
    - "setoption name EvalFile value hce"

The search parameters are compile-time constants. Building with `--features tune` makes them UCI
options too, for tuning (see [tools/spsa.py](tools/spsa.py) and
[params.rs](engine/src/engine/search/params.rs)).

# Tools

## Benchmarking

There is an internal benchmarking tool for benchmarking performance of the engine. This is also important in testing changes.

A benchmark can be run by using the 'bench' command.
The best way to benchmark is to clone the repository and run the custom cargo command

    cargo benchmark

To save a baseline to compare against, append 'save'

    cargo benchmark save

For move generator speed alone, `cargo run --release --example perftbench` runs a fixed perft
workload.

## Validator

A validator is also available. It is used exclusively for testing. It validates that the move generator is valid, and can track any errors. This makes it easy to identify bugs in the move generator.

To run this use the custom cargo command

    cargo validate

## Testing, tuning and training data

All match tools use [fastchess](https://github.com/Disservin/fastchess) and an opening book such
as 8moves_v3.pgn.

  - [tools/sprt.sh](tools/sprt.sh): SPRT test of a new build against a baseline.
  - [tools/spsa.py](tools/spsa.py): SPSA tuning of the search parameters (needs a `--features tune` build).
  - [tools/ccrl](tools/ccrl): gauntlet against CCRL-rated engines at 2'+1", and
    [rating.py](tools/ccrl/rating.py) to compute the rating from its PGN.
  - [tools/datagen.sh](tools/datagen.sh): self-play games at a fixed node count, as training data.
  - The tuner (`cargo run --release -p tuner -- ...`):
    - `extract <out.fen> <games.pgn>...` extracts quiet positions labelled with the game result
      (every 20th game is held out for validation).
    - `tune <data.fen> <out_dir> [epochs] [lr] [l2]` tunes all evaluation weights with gradient
      descent (Texel tuning), and writes a new `eval_consts.rs`. The 3.0 weights came from
      `tune games.fen out 1000 1.0 0.001` on 5.9M positions from 50 000 self-play games.
    - `checklin <fen>` checks that the evaluation is linear in its weights, which the tuner relies on.

# Implementation

Move generation
  - Pregenrerated sliding piece attack tables using BMI2's PEXT instructions
  - Many other pregenerated tables to assist in pseudo legal move generation, pin masks etc. to avoid run time calculations
  - Captures-only generation for the quiescence search
  - This results in a very fast move generator rivaling the best engines' generators, and often beating them in perft speed

Search
  - Principal variation search (negamax alpha beta) followed by quiescence search
  - Iterative deepening with growing aspiration window
  - Lazy SMP multithreading
  - Transposition table (replace always, also used in quiescence search)
  - Check extensions and singular extensions with multi-cut
  - Mate distance pruning, reverse futility pruning, null move pruning (depth and eval dependent),
    ProbCut, internal iterative reduction
  - Futility pruning, late move pruning and SEE pruning of moves
  - Late move reductions, adjusted by history
  - Quiescence search with delta and SEE pruning
  - Correction history: the static eval is corrected by its average error per pawn structure
  - Move ordering
    - Transposition table move
    - Captures by MVV-LVA and capture history, losing captures (SEE) last
    - Queen promotions with the captures, underpromotions last
    - Killer moves
    - Quiet history: butterfly, from-to and continuation history (1 and 2 plies back), with history malus
  - Histories, eval cache and pawn hash table kept between moves of a game
  - Time management by best move stability, with soft and hard limits
  - 50 move rule, 3-fold repetition and insufficient material draw detection

Evaluation (all weights Texel tuned, interpolated between early and late game)
  - Material and piece square tables
  - Mobility, safe from enemy pawns
  - Pawn structure: doubled, isolated, backward, supported and phalanx pawns (cached in a pawn hash table)
  - Passed pawns: rank, king distances, blockers, free stop square, safe path, rook behind
  - King safety: attackers and attack units on the king zone, safe checks, pawn shield, shelter and storm by file
  - Threats: pawn attacks on pieces, minor and rook threats on major pieces, hanging pieces,
    weak pawns, king threats, pawn push threats
  - Outposts, bishop pair, rooks on (semi) open files and the 7th rank, tempo
  - Endgame scaling for opposite colored bishops and pawnless positions
