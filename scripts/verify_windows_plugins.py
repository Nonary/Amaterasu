"""Check the output of qualify_windows_plugins.ps1. Run with FFmpeg available."""

import argparse
import csv
import json
from math import ceil
from pathlib import Path
from statistics import fmean, median
import subprocess

ROUTES = ["builtin", "user", "admin", "root"]
METRICS = ["pointer", "stick", "stereo_5ms", "worker_stick", "worker_feedback"]


def check(test, message):
    if not test:
        raise ValueError(message)


def check_frames(path):
    for index in range(2):
        source = path / f"frame-{index}.h264"
        rgb = subprocess.check_output([
            "ffmpeg", "-v", "error", "-xerror", "-i", str(source),
            "-frames:v", "1", "-pix_fmt", "rgb24", "-f", "rawvideo", "-",
        ])
        check(len(rgb) == 320 * 180 * 3, f"Missing or incomplete picture in {source}")
        check(min(rgb[::3]) >= 122 and max(rgb[::3]) <= 134
              and max(rgb[1::3]) <= 6 and max(rgb[2::3]) <= 6,
              f"Unexpected color in {source}")


def record(path, name, prefix):
    text = (path / f"{name}.out").read_text(encoding="utf-8")
    check(text.count(prefix) == 1 and "test result: ok. 1 passed; 0 failed; 0 ignored;" in text,
          f"Missing or failed trial {name}")
    return json.loads(text.split(prefix)[1].splitlines()[0])


def p99(values):
    data = sorted(values)
    return data[ceil(len(data) * .99) - 1]


def performance(path, privileged):
    # Keep each control with its candidate. Never pool events across runs.
    rows = {}

    def add(key, off, on, batch=1):
        rows.setdefault(key, []).append((p99(off) / batch, p99(on) / batch))

    for i in range(5):
        trial = record(path, f"processing-{i}", "PROCESSING ")
        check(trial["active_workers"] == 1 and trial["backend"] == "appcontainer"
              and trial["debug_assertions"] is False, "Expected a live AppContainer release run")
        check(trial["columns"] == METRICS and trial["batch"] == [64, 64, 16, 1, 1]
              and trial["warmup"] == 128 and trial["samples"] == 2048
              and len(trial["play_setup_ns"]) == 128, "Unexpected processing workload")
        add("PLAY", *zip(*trial["play_setup_ns"], strict=True))
        for phase in ("enabled_ns", "revoked_ns"):
            pairs = trial[phase]
            check(len(pairs) == 2048, f"Truncated {phase} trial {i}")
            off, on = zip(*pairs, strict=True)
            for j, name in enumerate(METRICS):
                add(f"{phase}/{name}", [row[j] for row in off], [row[j] for row in on],
                    trial["batch"][j])
        if privileged:
            mixed = record(path, f"mixed-{i}", "MIXED_TIMINGS ")
            check(mixed["columns"] == ROUTES and len(mixed["prepare_ns"]) == 512,
                  f"Unexpected session workload in trial {i}")
            calls = list(zip(*mixed["prepare_ns"], strict=True))
            check(len(calls) == 4, "Expected four prepare routes")
            for j in range(1, 4):
                add(f"prepare/{ROUTES[j]}", calls[0], calls[j])
        layers = {}
        for depth in (0, 1, 3):
            with (path / f"layers-{i}-{depth}.out").open(encoding="utf-8") as file:
                samples = list(csv.DictReader(file))
            check(len(samples) == 15000 and all(
                int(row["hooks_per_stage"]) == depth and int(row["iteration"]) == n
                for n, row in enumerate(samples, 1)), "Unexpected hook samples")
            layers[depth] = [int(row["elapsed_ns"]) for row in samples]
        for depth in (1, 3):
            add(f"layers/{depth}", layers[0], layers[depth])
    return {
        key: {
            "baseline_p99_us": median(a for a, _ in pairs) / 1000,
            "candidate_p99_us": median(b for _, b in pairs) / 1000,
            "mean_paired_change_us": fmean(b - a for a, b in pairs) / 1000,
        }
        for key, pairs in rows.items()
    }


def verify(path):
    report = json.loads((path / "report.json").read_text(encoding="utf-8"))
    check(report["state"] == "passed" and report["results"]
          and all(r["passed"] and r["exit_code"] == 0 for r in report["results"]),
          "Incomplete or failed test suite")
    privileged = report["mode"] in ("Elevated", "System")
    names = {r["test"] for r in report["results"]}
    if "processing-0" in names:
        expected = {f"{tag}-{i}" for i in range(5) for tag in ("processing", "trace")}
        expected.update(f"layers-{i}-{depth}" for i in range(5) for depth in (0, 1, 3))
        if privileged:
            expected.update(f"mixed-{i}" for i in range(5))
        check(names == expected, "Incomplete benchmark")
        return performance(path, privileged)
    expected = {"sdk", "interfaces", "launcher", "user", "admin", "session",
                "frame", "endpoints", "controls", "audio"}
    expected.update({"fulltrust", "native", "coexistence"} if privileged else {"refused"})
    check(names == expected, "Incomplete qualification")
    audio = (path / "audio.out").read_text(encoding="utf-8")
    check("test result: ok. 4 passed; 0 failed; 0 ignored;" in audio, "Incomplete Opus tests")
    check_frames(path)
    return {"mode": report["mode"], "passed": sorted(names), "decoded_pictures": 2}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    print(json.dumps(verify(parser.parse_args().directory), indent=2))
