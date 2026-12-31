"""Build the pinned test worker and run synthetic PLAY checks on Linux or Windows."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys

SDK = Path(__file__).resolve().parents[1] / "sdk"


def executable(manifest, name, command, *options):
    args = ["cargo", command, "--locked", "--manifest-path", SDK / manifest / "Cargo.toml",
            "--message-format=json-render-diagnostics", *options]
    output = subprocess.check_output(args, cwd=SDK, text=True, encoding="utf-8")
    paths = {r["executable"] for r in map(json.loads, output.splitlines())
             if r.get("executable") and r["target"]["name"] == name}
    if len(paths) != 1:
        raise RuntimeError(f"Expected one executable for {name}, got {paths}")
    return Path(paths.pop()).resolve(strict=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pulse", action="store_true", help="also decode audio on a private Linux sound server")
    args = parser.parse_args()
    if sys.platform not in ("linux", "win32") or (args.pulse and sys.platform != "linux"):
        parser.error("Use Linux for --pulse. Synthetic samples also run on Windows.")
    worker = executable("host", "sample_worker", "build", "--features", "worker", "--test", "sample_worker")
    core = executable("host-runtime", "streaming_host_core", "test", "-p", "streaming-host-core",
                      "--lib", "--no-run")
    env = dict(os.environ, VIBESHINE_TEST_SAMPLE_WORKER=str(worker))
    if sys.platform == "linux":
        env["STREAMING_SDK_REQUIRE_BWRAP"] = "1"
    tests = [core, "--ignored", "signed_samples_"]
    names = subprocess.check_output([*tests, "--list"], text=True)
    for feature in ("pcm_filter_", "haptics_", "filter_preserves_", "scope_composition_", "crash_and_timeout_",
                    "slow_plans_", "two_independent_", "storage_delay_"):
        if "signed_samples_" + feature not in names:
            raise RuntimeError(f"Missing signed sample test for {feature}")
    subprocess.run([*tests, "--test-threads=1", "--nocapture"], env=env, check=True)
    if args.pulse:
        subprocess.run([sys.executable, "-B", SDK / "scripts/test-private-pulse.py", core, worker],
                       env=env, check=True)


if __name__ == "__main__":
    main()
