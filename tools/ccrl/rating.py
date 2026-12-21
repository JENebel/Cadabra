#!/usr/bin/env python3
"""Cadabra's rating from a CCRL gauntlet PGN (tools/ccrl/run.sh).

Maximum-likelihood rating against the opponents' CCRL Blitz ratings, with a 95% interval from
the per-game score variance (so draws count correctly). Games that ended by an engine failure
(illegal move, time forfeit, disconnect, stall) are not chess results and are left out.

Usage: tools/ccrl/rating.py tools/ccrl/results/ccrl_<timestamp>.pgn
"""
import math, re, sys

RATINGS = {"Axolotl_1.9": 2518, "Barbarossa_0.8.0": 2621, "Dumb_2.3": 2833, "Stash_27.0": 3049}
FAILURE = re.compile(r"illegal|time|disconnect|stall|crash", re.I)

def games(path):
    tags = {}
    for line in open(path, errors="replace"):
        m = re.match(r'\[(\w+) "(.*)"\]', line)
        if m:
            tags[m.group(1)] = m.group(2)
        elif tags and not line.strip() and "Result" in tags and "Termination" in tags:
            yield tags
            tags = {}

stats = {k: [0, 0, 0] for k in RATINGS}  # Cadabra's wins, draws, losses per opponent
excluded = 0
for g in games(sys.argv[1]):
    if g["Result"] == "*":
        continue
    if FAILURE.search(g["Termination"]):
        excluded += 1
        continue
    white = g["White"] == "Cadabra"
    opp = g["Black"] if white else g["White"]
    if g["Result"] == "1/2-1/2":
        stats[opp][1] += 1
    else:
        stats[opp][0 if (g["Result"] == "1-0") == white else 2] += 1

data = [(RATINGS[k], *v) for k, v in stats.items() if sum(v)]
expected = lambda r, o: 1 / (1 + 10 ** ((o - r) / 400))
loglik = lambda r: sum((w + d / 2) * math.log(expected(r, o)) + (l + d / 2) * math.log(1 - expected(r, o))
                       for o, w, d, l in data)
rating = max((x / 10 for x in range(15000, 40000)), key=loglik)

# Fisher information with the observed per-game score variance
c, info = math.log(10) / 400, 0.0
for o, w, d, l in data:
    n = w + d + l
    s = (w + d / 2) / n
    var = max((w * (1 - s) ** 2 + d * (0.5 - s) ** 2 + l * s ** 2) / n, 1e-9)
    p = expected(rating, o)
    info += n * (c * p * (1 - p)) ** 2 / var

total = sum(w + d + l for _, w, d, l in data)
print(f"Cadabra: {rating:.0f} +/- {1.96 / math.sqrt(info):.0f} (95%) from {total} games, {excluded} engine failures excluded")
for k, (w, d, l) in stats.items():
    n = w + d + l
    if n:
        s = min(max((w + d / 2) / n, 0.001), 0.999)
        print(f"  {k:18} {RATINGS[k]}  +{w} ={d} -{l}  {100 * (w + d / 2) / n:5.1f}%  perf {RATINGS[k] + 400 * math.log10(s / (1 - s)):.0f}")
