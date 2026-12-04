#!/usr/bin/env python3
"""Turn criterion results into a pass/fail check.

  bench-compare.py save  <out.json> [--note TEXT] record the latest run
  bench-compare.py check <baseline.json> [--max-regression 0.20]

Reads target/criterion/<group>/<bench>/new/estimates.json (the most recent
`cargo bench` run) and compares each bench's median with the baseline. `check`
exits 1 if any bench is slower than the baseline by more than the limit, or if
a baseline bench is missing from the run.
"""

import argparse
import json
import os
import sys

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
CRITERION = os.path.join(os.environ.get("CARGO_TARGET_DIR", os.path.join(ROOT, "target")), "criterion")


def latest():
    """{"group/bench": median_ns} from the last run."""
    out = {}
    for dirpath, _dirs, files in os.walk(CRITERION):
        if os.path.basename(dirpath) == "new" and "estimates.json" in files:
            with open(os.path.join(dirpath, "estimates.json")) as f:
                median = json.load(f)["median"]["point_estimate"]
            name = os.path.relpath(os.path.dirname(dirpath), CRITERION)
            out[name.replace(os.sep, "/")] = median
    return out


def fmt(ns):
    return f"{ns / 1e6:.2f} ms" if ns >= 1e5 else f"{ns / 1e3:.1f} µs"


def main():
    ap = argparse.ArgumentParser()
    sub = ap.add_subparsers(dest="cmd", required=True)
    s = sub.add_parser("save")
    s.add_argument("out")
    s.add_argument("--note", default="", help="what the run was recorded on")
    c = sub.add_parser("check")
    c.add_argument("baseline")
    c.add_argument("--max-regression", type=float, default=0.20)
    args = ap.parse_args()

    results = latest()
    if not results:
        sys.exit(f"no criterion results under {CRITERION}; run cargo bench first")

    if args.cmd == "save":
        with open(args.out, "w") as f:
            data = {"median_ns": dict(sorted(results.items()))}
            if args.note:
                data["note"] = args.note
            json.dump(data, f, indent=2)
            f.write("\n")
        for name, ns in sorted(results.items()):
            print(f"{name:32} {fmt(ns)}")
        return

    with open(args.baseline) as f:
        baseline = json.load(f)["median_ns"]
    failed = False
    for name, base in sorted(baseline.items()):
        now = results.get(name)
        if now is None:
            print(f"{name:32} MISSING from this run")
            failed = True
            continue
        change = now / base - 1
        verdict = "FAIL" if change > args.max_regression else "ok"
        failed |= verdict == "FAIL"
        print(f"{name:32} {fmt(base):>10} -> {fmt(now):>10}  {change:+7.1%}  {verdict}")
    if failed:
        sys.exit(f"regression above {args.max_regression:.0%}")


if __name__ == "__main__":
    main()
