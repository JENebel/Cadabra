#!/usr/bin/env python3
"""Cadabra's rating from a CCRL gauntlet PGN (tools/ccrl/run.sh).

Maximum-likelihood rating against the opponents' CCRL Blitz ratings (from engines.conf), with a
confidence interval from the per-game score variance (so draws count correctly). Games that ended
by an engine failure (illegal move, time forfeit, disconnect, stall) are not chess results and are
left out. Opponents in the PGN that are missing from engines.conf are reported and ignored.

Usage: tools/ccrl/rating.py <results/ccrl_<timestamp>.pgn> [--confidence 95] [--engines engines.conf]
"""
import argparse, math, os, re
from statistics import NormalDist

parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
parser.add_argument("pgn")
parser.add_argument("--confidence", type=float, default=95.0, help="confidence level in percent (e.g. 95, 97.5, 99)")
parser.add_argument("--engines", default=os.path.join(os.path.dirname(os.path.abspath(__file__)), "engines.conf"))
parser.add_argument("--name", default="Cadabra", help="name of the tested engine in the PGN")
args = parser.parse_args()
if not 0 < args.confidence < 100:
    parser.error("--confidence must be between 0 and 100")

RATINGS = {}
for line in open(args.engines):
    fields = [f.strip() for f in line.split("|")]
    if len(fields) >= 2 and fields[0] and not fields[0].startswith("#"):
        RATINGS[fields[0]] = float(fields[1])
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

stats = {}  # tested engine's wins, draws, losses per opponent
excluded, unknown = 0, set()
for g in games(args.pgn):
    if g["Result"] == "*" or args.name not in (g["White"], g["Black"]):
        continue
    if FAILURE.search(g["Termination"]):
        excluded += 1
        continue
    white = g["White"] == args.name
    opp = g["Black"] if white else g["White"]
    if opp not in RATINGS:
        unknown.add(opp)
        continue
    s = stats.setdefault(opp, [0, 0, 0])
    if g["Result"] == "1/2-1/2":
        s[1] += 1
    else:
        s[0 if (g["Result"] == "1-0") == white else 2] += 1

if unknown:
    print(f"Not in {args.engines}, ignored: {', '.join(sorted(unknown))}")
data = [(RATINGS[k], *v) for k, v in stats.items()]
if not data:
    raise SystemExit("No finished games against known opponents")
expected = lambda r, o: 1 / (1 + 10 ** ((o - r) / 400))
def loglik(r):
    return sum((w + d / 2) * math.log(expected(r, o)) + (l + d / 2) * math.log(1 - expected(r, o)) for o, w, d, l in data)
rating = max((x / 10 for x in range(5000, 50000)), key=loglik)

# Fisher information with the observed per-game score variance
c, info = math.log(10) / 400, 0.0
for o, w, d, l in data:
    n = w + d + l
    s = (w + d / 2) / n
    var = max((w * (1 - s) ** 2 + d * (0.5 - s) ** 2 + l * s ** 2) / n, 1e-9)
    p = expected(rating, o)
    info += n * (c * p * (1 - p)) ** 2 / var

z = NormalDist().inv_cdf(0.5 + args.confidence / 200)
total = sum(w + d + l for _, w, d, l in data)
print(f"{args.name}: {rating:.0f} +/- {z / math.sqrt(info):.0f} ({args.confidence:g}%) from {total} games, {excluded} engine failures excluded")
for k, (w, d, l) in sorted(stats.items(), key=lambda kv: RATINGS[kv[0]]):
    n = w + d + l
    s = min(max((w + d / 2) / n, 0.001), 0.999)
    print(f"  {k:20} {RATINGS[k]:5.0f}  +{w} ={d} -{l}  {100 * (w + d / 2) / n:5.1f}%  perf {RATINGS[k] + 400 * math.log10(s / (1 - s)):.0f}")
