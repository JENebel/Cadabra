#!/usr/bin/env python3
"""Report the progress of a long job (data generation, training) to Abra, the chess platform that
shows matches live. Python standard library only.

Usage:
  ABRA=https://... tools/report_job.py datagen <name> <data.bin> <state dir> [--target N] [--every 60]
  ABRA=https://... tools/report_job.py training <name> <training log> --epochs N [--every 60]
  Add --dry-run to print the reports instead of sending them; --once to send one report and exit.

datagen: positions are the data file's size / 32 bytes. Games, results and tablebase games come
from <state dir>/datagen.log, the process from <state dir>/datagen.pid (state "paused" when it is
stopped with SIGSTOP, "stopped" when it is gone).
training: one point per "epoch N  train L  valid L ..." line of the trainer's log.

Only https addresses are accepted (http only for 127.0.0.1 / localhost), with the normal
certificate check. Only outgoing connections; of the answer only the status is used. Everything but
the log lines is public on Abra: names and stats must not hold paths, user or host names.

The job's slug on Abra is made from the name as for matches (first 40 characters, everything but
letters and digits -> "-"). Ends by itself when the job is done or gone (one last report).
"""
import argparse, json, os, re, sys, time, urllib.parse, urllib.request

USER_AGENT = "chess-engine-dev-script"


def slug(name):
    return re.sub(r"[^A-Za-z0-9]", "-", name[:40])


def check_address(abra):
    u = urllib.parse.urlsplit(abra)
    if u.scheme == "https" or (u.scheme == "http" and u.hostname in ("127.0.0.1", "localhost")):
        return
    sys.exit("ABRA must be an https address (http only for 127.0.0.1 or localhost)")


def send(abra, name, body, dry):
    if dry:
        print(json.dumps(body, indent=1))
        return
    req = urllib.request.Request(f"{abra.rstrip('/')}/api/jobs/{slug(name)}", data=json.dumps(body).encode(),
                                 method="PUT", headers={"Content-Type": "application/json", "User-Agent": USER_AGENT})
    try:
        with urllib.request.urlopen(req, timeout=20) as r:
            r.read(512)  # only the status counts
    except Exception as e:  # Abra slow or down: the job goes on, try again next time
        print(f"report failed: {e}", file=sys.stderr)


def proc_state(pid_file):
    """'running', 'paused' (SIGSTOP) or None (no such process)"""
    try:
        pid = int(open(pid_file).read().strip())
        stat = open(f"/proc/{pid}/stat").read()
    except (OSError, ValueError):
        return None
    return "paused" if stat.rsplit(")", 1)[1].split()[0] in ("T", "t") else "running"


def tail(path, n):
    try:
        with open(path, "rb") as f:
            f.seek(0, 2)
            f.seek(max(0, f.tell() - 8192))
            return [l.decode(errors="replace") for l in f.read().splitlines()[-n:]]
    except OSError:
        return []


LOG_LINE = re.compile(r"(\d+) games, (\d+) positions, .*?white \+(\d+) =(\d+) -(\d+), (\d+) nodes/search"
                      r"(?:, (\d+) reached the tablebases)?")


def datagen(a):
    log = os.path.join(a.state, "datagen.log")
    # Start of the current run: the last "[date] start at 0 positions" line of history.txt (gen*.sh;
    # a start after a stop continues the run), else the folder's time
    started = int(os.path.getmtime(a.state) * 1000)
    for l in reversed(tail(os.path.join(a.state, "history.txt"), 50)):
        m = re.match(r"\[(\d{4}-\d\d-\d\d \d\d:\d\d:\d\d)\] start at 0 positions", l)
        if m:
            started = int(time.mktime(time.strptime(m.group(1), "%Y-%m-%d %H:%M:%S")) * 1000)
            break
    last = None  # (time, positions) of the previous report
    while True:
        try:
            done = os.path.getsize(a.data) // 32
        except OSError:
            done = 0
        state = proc_state(os.path.join(a.state, "datagen.pid"))
        now = time.time()
        rate = None  # unknown until two reports were made
        if last and now > last[0]:
            rate = max(0.0, (done - last[1]) / (now - last[0])) if state == "running" else 0.0
        last = (now, done)
        lines = tail(log, 5)
        stats = {}
        for l in reversed(lines):
            m = LOG_LINE.search(l)
            if m:
                g = [int(x) if x else 0 for x in m.groups()]
                stats = {"games": g[0], "white wins": g[2], "draws": g[3], "black wins": g[4], "nodes/search": g[5]}
                if m.group(7):
                    stats["reached the tablebases"] = g[6]
                break
        finished = a.target and done >= a.target
        body = {
            "name": a.name, "kind": "datagen",
            "state": "done" if finished else (state or "stopped"),
            "progress": {"done": done, "total": a.target or None, "unit": "positions"},
            "rate": {"value": round(rate, 1), "unit": "positions/s"} if rate is not None else None,
            "eta_s": int((a.target - done) / rate) if rate and a.target else None,
            "stats": stats, "log": lines, "started_at": started, "report_s": a.every,
        }
        send(a.abra, a.name, body, a.dry_run)
        if a.once or finished or state is None:
            return
        time.sleep(a.every)


EPOCH_LINE = re.compile(r"^epoch\s+\d+\s+train .*$", re.M)
EPOCH = re.compile(r"epoch\s+(\d+)\s+train ([\d.]+)\s+valid ([\d.]+)\s+(\d+) positions/s")


def training(a):
    # The run's start, kept next to the log so that a restarted reporter continues the same run
    mark = a.log + ".started"
    try:
        started = int(open(mark).read().strip())
    except (OSError, ValueError):
        started = int(time.time() * 1000)
        with open(mark, "w") as f:
            f.write(f"{started}\n")
    sent = 0  # epochs reported
    idle = 0.0
    body = None
    while True:
        try:
            text = open(a.log).read()
        except OSError:
            text = ""
        epochs = EPOCH.findall(text)
        if len(epochs) == sent and body and not a.once:
            send(a.abra, a.name, body, a.dry_run)  # no new epoch: repeat the last report (still alive)
        for e in epochs[sent:]:
            n, tr, va, rate = int(e[0]), float(e[1]), float(e[2]), int(e[3])
            body = {
                "name": a.name, "kind": "training", "state": "done" if n >= a.epochs else "running",
                "progress": {"done": n, "total": a.epochs, "unit": "epochs"},
                "rate": {"value": rate, "unit": "positions/s"}, "eta_s": None,
                "stats": {"epoch": n, "train loss": tr, "valid loss": va},
                "series": {"train loss": tr, "valid loss": va},
                # only the epoch lines: the log's head names files and folders
                "log": [" ".join(l.split()) for l in EPOCH_LINE.findall(text)][:int(n)][-5:],
                "started_at": started, "report_s": a.every,
            }
            send(a.abra, a.name, body, a.dry_run)
            idle = 0.0
        sent = len(epochs)
        if a.once or sent >= a.epochs:
            return
        time.sleep(a.every)
        idle += a.every
        if idle > 6 * 3600:  # no epoch for 6 hours: the training is gone
            return


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="kind", required=True)
    d = sub.add_parser("datagen")
    d.add_argument("name"); d.add_argument("data"); d.add_argument("state")
    d.add_argument("--target", type=int, default=0)
    t = sub.add_parser("training")
    t.add_argument("name"); t.add_argument("log")
    t.add_argument("--epochs", type=int, required=True)
    for s in (d, t):
        s.add_argument("--every", type=int, default=60, help="seconds between reports (training: repeats)")
        s.add_argument("--dry-run", action="store_true")
        s.add_argument("--once", action="store_true")
    a = p.parse_args()
    a.abra = os.environ.get("ABRA", "")
    if not a.dry_run:
        if not a.abra:
            sys.exit("Set ABRA to Abra's address, or use --dry-run")
        check_address(a.abra)
    if len(a.name) > 80:
        sys.exit("The name may have at most 80 characters")
    (datagen if a.kind == "datagen" else training)(a)


if __name__ == "__main__":
    main()
