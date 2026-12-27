#!/usr/bin/env python3
"""SPSA tuning of Cadabra's search parameters (UCI spin options) with fastchess.

Each iteration perturbs every parameter by +-c in a random direction, plays a short
match between the + and - engines, and moves the parameters along the direction that
won. Uses the same schedule as Fishtest: c_k = c / k^0.101, a_k = a / (A + k)^0.602,
with a chosen so that the final step is r_end * c_end^2 per game pair point.

The engine must be built with the `tune` feature, which makes the search parameters UCI options:
  cargo build --release --features tune

Usage:
  tools/spsa.py --engine target/release/cadabra --book 8moves_v3.pgn \\
      --fastchess path/to/fastchess --iterations 1000 --pairs 11 --state spsa.json

The state file is rewritten after every iteration, so a run can be stopped and resumed.
Edit PARAMS below to choose what is tuned: (name, start, min, max, c_end).
"""

import argparse, json, math, os, random, re, subprocess, sys, tempfile

# (UCI option, start value, min, max, c_end: perturbation size at the end of the run)
PARAMS = [
    ("RfpMargin",     75,  20, 200, 8),
    ("RfpMaxDepth",    6,   3,  12, 1),
    ("FpMargin",      100,  20, 300, 10),
    ("FpMaxDepth",     4,   1,   8, 1),
    ("LmpBase",        2,   1,  12, 1),
    ("QsDelta",      214,  50, 500, 20),
    ("AspWindow",     26,  10,  80, 4),
    ("NmpBase",        1,   1,   5, 1),
    ("NmpDepthDiv",    2,   2,  10, 1),
    ("NmpEvalDiv",   197, 100, 600, 20),
    ("IirDepth",       5,   2,  10, 1),
    ("LmrMinMoves",    4,   2,  10, 1),
    ("LmrMoves2",      6,   3,  20, 1),
    ("LmrHistDiv",  7894, 2000, 20000, 800),
    ("SeePruneDepth",  7,   2,  10, 1),
    ("SeeQuiet",      56,  20, 200, 8),
    ("SeeCapture",    92,  30, 300, 10),
    ("SingularDepth",  8,   5,  12, 1),
    ("SingularMul",   27,   8,  96, 4),
    ("ProbcutMargin", 201, 100, 400, 20),
    ("HistBonusMul", 152,  50, 500, 15),
    ("HistBonusMax", 1462, 400, 5000, 120),
    ("LmpMaxDepth",    4,   1,   8, 1),
    ("ProbcutDepth",   5,   2,  10, 1),
]

R_END = 0.002        # final learning rate relative to c_end^2
ALPHA, GAMMA = 0.602, 0.101


def play(args, plus, minus):
    """Play args.pairs game pairs between the plus and minus settings, return (wins, losses) of plus."""
    def engine(name, values):
        opts = [f"option.{k}={round(v)}" for k, v in values.items()]
        opts += [f"option.{kv}" for kv in args.fixed]
        return ["-engine", f"cmd={args.engine}", f"name={name}"] + opts

    cmd = [args.fastchess, *engine("plus", plus), *engine("minus", minus),
           "-each", f"tc={args.tc}",
           "-openings", f"file={args.book}", "format=pgn", "order=random", f"-srand", str(random.randrange(1 << 30)),
           "-rounds", str(args.pairs), "-games", "2", "-repeat", "-concurrency", str(args.concurrency),
           "-draw", "movenumber=40", "movecount=8", "score=10",
           "-resign", "movecount=3", "score=600", "twosided=true"]
    out = subprocess.run(cmd, capture_output=True, text=True).stdout
    wins = losses = 0
    for m in re.finditer(r"Finished game \d+ \((\w+) vs (\w+)\): (1-0|0-1|1/2-1/2)", out):
        white, _, res = m.groups()
        if res == "1/2-1/2":
            continue
        white_won = res == "1-0"
        if (white == "plus") == white_won:
            wins += 1
        else:
            losses += 1
    return wins, losses


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--engine", required=True)
    ap.add_argument("--book", required=True)
    ap.add_argument("--fastchess", default="fastchess")
    ap.add_argument("--iterations", type=int, default=1000)
    ap.add_argument("--pairs", type=int, default=max(1, (os.cpu_count() or 2) - 1), help="game pairs per iteration")
    ap.add_argument("--concurrency", type=int, default=max(1, (os.cpu_count() or 2) - 1))
    ap.add_argument("--tc", default="5+0.05")
    ap.add_argument("--state", default="spsa.json")
    ap.add_argument("--fixed", nargs="*", default=["Hash=16"], metavar="NAME=VALUE",
                    help="UCI options set on both engines but not tuned (default: Hash=16)")
    args = ap.parse_args()

    if os.path.exists(args.state):
        with open(args.state) as f:
            state = json.load(f)
        print(f"Resuming from iteration {state['k']}")
    else:
        state = {"k": 0, "theta": {p[0]: float(p[1]) for p in PARAMS}, "history": []}

    n = args.iterations
    big_a = 0.1 * n
    for k in range(state["k"] + 1, n + 1):
        theta = state["theta"]
        plus, minus, signs = {}, {}, {}
        for name, _, lo, hi, c_end in PARAMS:
            c = c_end * n ** GAMMA / k ** GAMMA           # c_k, equals c_end at k = n
            d = random.choice((-1, 1))
            signs[name] = (d, c)
            plus[name] = min(hi, max(lo, theta[name] + d * c))
            minus[name] = min(hi, max(lo, theta[name] - d * c))

        wins, losses = play(args, plus, minus)
        result = wins - losses

        for name, _, lo, hi, c_end in PARAMS:
            d, c = signs[name]
            a_end = R_END * c_end ** 2
            a = a_end * (big_a + n) ** ALPHA / (big_a + k) ** ALPHA
            theta[name] = min(hi, max(lo, theta[name] + a * result * d / c))

        state["k"] = k
        state["history"].append({"k": k, "result": result})
        tmp = args.state + ".tmp"
        with open(tmp, "w") as f:
            json.dump(state, f, indent=1)
        os.replace(tmp, args.state)

        values = "  ".join(f"{name}={theta[name]:.1f}" for name, *_ in PARAMS)
        print(f"[{k}/{n}] +{wins} -{losses}  {values}", flush=True)


if __name__ == "__main__":
    main()
