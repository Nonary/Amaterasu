"""Run one commit-bound offer on the local archived installation. No uploads."""

import argparse
import json
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

from check_reference import PINS, ROOT
from release_candidate import check_original, sha, unpack

TESTS = ROOT / "packaging/modules/tests"


def run_trial(script, *args):
    subprocess.run([sys.executable, "-B", "-u", TESTS / script, *args], check=True)


def main():
    if not __debug__ or sys.platform not in ("linux", "win32"):
        raise RuntimeError("Use native Linux or Windows with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--package", type=Path, required=True)
    parser.add_argument("--archive", type=Path, required=True)
    parser.add_argument("--pin", required=True)
    parser.add_argument("--revision", required=True)
    parser.add_argument("--proof", type=Path, required=True)
    args = parser.parse_args()
    platform = "windows" if sys.platform == "win32" else "linux"
    reference = ROOT / "reference" / platform / "reference.json"
    pin = PINS[platform]
    if sha(reference) != pin:
        raise ValueError("Wrong reference")
    installed = json.loads(reference.read_bytes())["deployment"]
    with tempfile.TemporaryDirectory() as work:
        seed = Path(work)
        feeds = seed / "feeds"
        unpack(args.archive, args.pin, args.revision, platform, feeds)
        if platform == "linux":
            run_trial(
                "qualify.py",
                "run",
                "--package",
                args.package,
                "--reference",
                reference,
                "--pin",
                pin,
                "--feeds",
                feeds,
                "--proof",
                args.proof,
                "--scenario",
                "candidate",
                "--jobs",
                "2",
            )
        else:
            # The existing-vault runner verifies the complete deployment against
            # the pinned reference, both before and after its private installation.
            shutil.copytree(args.package, seed / "package", symlinks=True)
            shutil.copyfile(reference, seed / "reference.json")
            check_original(seed, platform)
            files = sorted(seed.rglob("*"))
            if any(p.is_symlink() or p.is_junction() for p in files):
                raise ValueError("Links are not permitted in a native trial")
            manifest = seed / "check.sha256"
            manifest.write_text(
                "".join(
                    f"{sha(p)}  {p.relative_to(seed).as_posix()}\n"
                    for p in files
                    if p.is_file()
                ),
                encoding="utf-8",
                newline="\n",
            )
            run_trial(
                "windows_native.py",
                "--seed",
                seed,
                "--pin",
                pin,
                "--manifest-sha256",
                sha(manifest),
                "--proof",
                args.proof,
                "--change",
                "candidate",
            )
        offer = sha(feeds / "candidate/release.json")
    result = {
        "platform": platform,
        "revision": args.revision,
        "archive": args.pin,
        "offer": offer,
        "reference": pin,
        "files": len(installed),
    }
    with (args.proof / "receipt.json").open("x", encoding="utf-8") as stream:
        json.dump(result, stream, sort_keys=True)
    print(json.dumps(result))


if __name__ == "__main__":
    main()
