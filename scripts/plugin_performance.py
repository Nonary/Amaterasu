"""Summarize Amaterasu video timing traces, keeping each run and clock origin separate."""

import argparse
from collections import Counter, defaultdict
import json
from pathlib import Path
import sys


def distribution(values):
    """Nearest-rank percentiles in microseconds, with the actual sample count."""
    if not values:
        return {"n": 0}
    values.sort()
    n = len(values)
    return {
        "n": n,
        **{name: values[(n * rank - 1) // 1000]
           for name, rank in (("p50", 500), ("p95", 950), ("p99", 990), ("p99.9", 999))},
        "max": values[-1],
    }


def integer(value):
    if type(value) is not int or value < 0:
        raise ValueError("expected a nonnegative integer")
    return value


STAGES = ("capture_us", "submit_us", "output_us", "ready_us", "socket_us")
ORIGINS = ("presentation", "capture_observed", "output_observed")


class Group:
    def __init__(self):
        self.outcomes = Counter()
        self.over_budget = 0
        self.first_us = float("inf")
        self.last_us = 0
        self.timings = {stage: [] for stage in (*STAGES, "submit_to_output_us")}

    def record(self, row):
        self.first_us = min(self.first_us, row["at_us"])
        self.last_us = max(self.last_us, row["at_us"])
        self.outcomes[row["outcome"]] += 1
        self.over_budget += int(row["overdue"])
        if row["outcome"] != "completed":
            return
        # A missing marker is not a zero-duration operation.
        for key in STAGES:
            if row[key] is not None:
                self.timings[key].append(row[key])
        if row["submit_us"] is not None and row["output_us"] is not None:
            self.timings["submit_to_output_us"].append(row["output_us"] - row["submit_us"])

    def summary(self, key):
        instance, budget, origin = key
        return dict(instance=instance, budget_us=budget, origin=origin,
                    first_us=self.first_us, last_us=self.last_us,
                    outcomes=self.outcomes, over_budget=self.over_budget,
                    missing_markers={k: self.outcomes["completed"] - len(self.timings[k])
                                     for k in STAGES},
                    latencies={k: distribution(v) for k, v in self.timings.items()})


def analyze(stream, warmup=0):
    header = json.loads(stream.readline())
    if header.get("video_trace") != 1:
        raise ValueError("expected an Amaterasu video trace v1, not a diagnostics snapshot")
    seconds = integer(header["seconds"])
    if not 0 <= warmup < seconds:
        raise ValueError("warmup must be shorter than the recording")
    groups = defaultdict(Group)
    frames = excluded = 0
    checkpoint = None
    finished = False
    for line in stream:
        if finished:
            raise ValueError("data after final checkpoint")
        if not line.endswith("\n"):
            break  # A torn last record never seals a capture.
        row = json.loads(line)
        if row["type"] == "checkpoint":
            if integer(row["observed"]) != frames + integer(row["export_dropped"]):
                raise ValueError("frame count does not match checkpoint")
            integer(row["diagnostics_dropped"])
            finished = row["finished"]
            if type(finished) is not bool:
                raise ValueError("invalid checkpoint")
            checkpoint = row
            continue
        if row["type"] != "frame" or row["origin"] not in ORIGINS:
            raise ValueError("unknown frame type or origin")
        if type(row["overdue"]) is not bool or integer(row["at_us"]) >= seconds * 1_000_000:
            raise ValueError("invalid frame timing")
        times = [integer(row[k]) for k in STAGES if row[k] is not None]
        times.append(integer(row["elapsed_us"]))
        if times != sorted(times):
            raise ValueError("out-of-order frame stages")
        frames += 1
        if row["at_us"] < warmup * 1_000_000:
            excluded += 1
            continue
        key = integer(row["instance"]), integer(row["budget_us"]), row["origin"]
        groups[key].record(row)

    problems = []
    if not finished:
        problems.append("missing final checkpoint")
    if checkpoint and (checkpoint["export_dropped"] or checkpoint["diagnostics_dropped"]):
        problems.append("reported trace loss")
    if not any(g.outcomes["completed"] for g in groups.values()):
        problems.append("no completed frames after warmup")
    return dict(seconds=seconds, warmup_seconds=warmup, frames=frames,
                excluded=excluded, checkpoint=checkpoint, problems=problems,
                groups=[groups[key].summary(key) for key in sorted(groups)])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("traces", nargs="+", type=Path)
    parser.add_argument("--warmup", type=float, default=0, help="seconds to skip in each trace")
    args = parser.parse_args()
    reports = []
    for path in args.traces:
        try:
            with path.open(encoding="utf-8") as stream:
                reports.append(dict(path=str(path), **analyze(stream, args.warmup)))
        except (OSError, ValueError, KeyError, TypeError, AttributeError) as exc:
            parser.error(f"{path}: {exc}")
    json.dump(reports, sys.stdout, indent=2)
    print()
    return int(any(r["problems"] for r in reports))


if __name__ == "__main__":
    sys.exit(main())
