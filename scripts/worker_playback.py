"""Qualify the Linux SDK frame plan and signed encoder on a synthetic Moonlight stream.

Set VIBESHINE_TEST_MOONLIGHT_CODEC_ORACLE as in docs/apollo-compatibility.md.
Run python3 scripts/worker_playback.py OUTPUT_DIRECTORY on an idle test host.
Use an unprivileged account with Bubblewrap, readelf and FFmpeg/libx264 installed.
Fetch the locked Cargo dependencies first. No desktop capture or devices are used.
Each 640x480 H.264 trial uses an independent receiver.
A test-only source opts into the desktop effect for effect and both.
The production Remote Input route is checked separately and must remain black.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import random
import resource
import shutil
import subprocess

from plugin_performance import analyze, distribution


ROOT = Path(__file__).resolve().parents[1]
RUNTIME = ROOT / "sdk/host-runtime"
TEST = "tests::remote_sessions::worker_playback::decoded_video"


def build(root, package, example=None):
    helper = shutil.which("codex-project-build")
    command = [helper, "cargo"] if helper else ["cargo"]
    command += ["build" if example else "test", "--manifest-path", root / "Cargo.toml",
                "-p", package, "--release",
                "--locked", "--offline", "--message-format=json-render-diagnostics"]
    command += ["--example", example] if example else ["--lib", "--no-run"]
    if package == "streaming-host-sdk":
        command += ["--features", "worker"]
    output = subprocess.check_output(command, cwd=ROOT, text=True)
    messages = (json.loads(line) for line in output.splitlines() if line.startswith("{"))
    target = example or package.replace("-", "_")
    path, = [obj["executable"] for obj in messages
             if obj.get("reason") == "compiler-artifact" and obj.get("executable")
             and obj["target"]["name"] == target]
    return path


def cpu_seconds():
    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    return usage.ru_utime + usage.ru_stime


def run(folder, route, tools, traced=True):
    folder.mkdir(mode=0o700)
    env = dict(os.environ, VIBESHINE_TEST_PLAYBACK_ROUTE=route,
               VIBESHINE_TEST_MOONLIGHT_CODEC_ORACLE=tools["receiver"],
               STREAMING_TEST_FFMPEG=tools["ffmpeg"],
               VIBESHINE_TEST_FFMPEG_WORKER=tools["worker"],
               VIBESHINE_TEST_FRAME_PLAN_WORKER=tools["plan"])
    for name in ("VIBESHINE_TEST_VIDEO_TRACE_DIR", "STREAMING_VIDEO_TRACE_SECONDS"):
        env.pop(name, None)
    if traced:
        env.update(VIBESHINE_TEST_VIDEO_TRACE_DIR=str(folder), STREAMING_VIDEO_TRACE_SECONDS="1")
    log = folder / "run.log"
    with log.open("w") as stream:
        before = cpu_seconds()
        trial = subprocess.run([tools["test"], "--ignored", "--exact", TEST, "--nocapture"],
                               stdout=stream, stderr=subprocess.STDOUT, env=env, timeout=45)
        if trial.returncode != 0:
            raise RuntimeError(f"{route} playback failed, see {log}")
        # Includes test orchestration, worker preparation, receiver and pixel validation.
        cpu_ms = round((cpu_seconds() - before) * 1000, 2)
    text = log.read_text()
    record, = [json.loads(line.removeprefix("PLAYBACK ")) for line in text.splitlines()
               if line.startswith("PLAYBACK ")]
    if record["route"] != route or f'Moonlight received {record["frames"]} video pictures' not in text:
        raise ValueError(f"{log}: receiver and decoder counts disagree")
    record["process_tree_cpu_ms"] = cpu_ms
    ns = record["encoder_ns"]
    # Handshake IDR is included in raw observations but excluded from steady state.
    record["first_encode_us"] = ns[0] / 1000
    record["steady_encode_us"] = distribution([n / 1000 for n in ns[1:]])
    if traced:
        trace, = folder.glob("video-*.jsonl")
        with trace.open() as stream:
            report = analyze(stream)
        if report["problems"]:
            raise ValueError(f"{trace}: {report['problems']}")
        group, = report["groups"]
        if group["origin"] != "output_observed" or group["outcomes"].get("completed", 0) < 45:
            raise ValueError(f"{trace}: expected one second of output-observed frames")
        record["trace"] = report
    (folder / "result.json").write_text(json.dumps(record, indent=2) + "\n")
    print(folder.name, "decoded", record["frames"], "first picture (us)",
          record["first_picture_us"], "steady encode (us)", record["steady_encode_us"], flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out", type=Path, help="new private output directory")
    parser.add_argument("--pairs", type=int, default=5)
    parser.add_argument("--receiver", default=os.getenv("VIBESHINE_TEST_MOONLIGHT_CODEC_ORACLE"))
    parser.add_argument("--ffmpeg", default=os.getenv("STREAMING_TEST_FFMPEG", "ffmpeg"))
    args = parser.parse_args()
    if os.geteuid() == 0 or args.pairs < 1:
        parser.error("use a non-root account and at least one pair")
    if not args.receiver or not shutil.which(args.receiver) or not shutil.which(args.ffmpeg):
        parser.error("set the executable receiver and FFmpeg paths")
    out = args.out.resolve()
    out.mkdir(mode=0o700)
    tools = {"receiver": str(Path(shutil.which(args.receiver)).resolve()),
             "ffmpeg": str(Path(shutil.which(args.ffmpeg)).resolve()),
             "worker": build(RUNTIME, "streaming-host-core", "ffmpeg_worker"),
             "plan": build(ROOT / "sdk/host", "streaming-host-sdk", "frame_plan"),
             "test": build(RUNTIME, "streaming-host-core")}
    manifests = {k: hashlib.sha256(Path(v).read_bytes()).hexdigest() for k, v in tools.items()}
    (out / "sha256.json").write_text(json.dumps(manifests, indent=2) + "\n")
    paths = ["builtin", "effect", "worker", "both"]
    randomizer = random.Random(48731)
    # Each four-round block uses a balanced Latin square. Every route appears
    # once in every position and directly precedes each other route once.
    order = []
    while len(order) < args.pairs:
        routes = randomizer.sample(paths, 4)
        for offset in randomizer.sample(range(4), 4):
            order.append([routes[(offset + i) % 4] for i in (0, 1, 3, 2)])
    order = order[:args.pairs]
    (out / "order.json").write_text(json.dumps(order, indent=2) + "\n")
    for index, routes in enumerate(order, 1):
        for route in routes:
            run(out / f"{index}-{route}", route, tools)
    for route in ["remote-input", "withdrawn", "revoke", "revoke-both"]:
        run(out / route, route, tools, traced=False)


if __name__ == "__main__":
    main()
