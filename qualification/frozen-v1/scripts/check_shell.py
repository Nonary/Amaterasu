"""Compare the full launcher surface to an independently archived baseline."""

import argparse
import hashlib
import json
import re
import shutil
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
REFERENCE = ROOT / "packaging/modules/shell-v1.json"
SHELL = ROOT / "crates/amaterasu-shell"
HANDOFF = ROOT / "streaming-sdk/modules/host/priority/src"


def digest(data):
    return hashlib.sha256(data).hexdigest()


def launcher_sources():
    # Normalize line endings since a Windows checkout may use CRLF. The archive
    # gate independently compares every installed file byte-for-byte.
    files = [
        *SHELL.rglob("*"),
        HANDOFF / "main.rs",
        HANDOFF.parent / "Cargo.toml",
        ROOT / "packaging/windows/setup/HostLauncher.cs",
        ROOT / "packaging/windows/setup/launcher.manifest",
        ROOT / "packaging/windows/Amaterasu.cmd",
        ROOT / "packaging/linux/modular.conf",
        *(ROOT / "packaging/linux").glob("*.service"),
        *(ROOT / "packaging/linux").glob("*.socket"),
        *(ROOT / "packaging/linux/shared-pool").rglob("*"),
    ]
    records = {}
    for path in files:
        if path.is_symlink():
            raise ValueError(f"unexpected link in bootstrap inputs at {path}")
        if path.is_file():
            records[path.relative_to(ROOT).as_posix()] = digest(
                path.read_bytes().replace(b"\r\n", b"\n")
            )
    # Only this capability transfer is linked from the priority library into
    # the launcher. The signed provider owns scheduling policy and thread work.
    bridge = (HANDOFF / "linux.rs").read_text(encoding="utf-8")
    for key, pattern in {
        "handoff": r"^pub fn hand_to_exec\(\).*?^\}",
        "capability": r"^const NICE: [^\n]+",
        "imports": r"^use rustix::thread::\{.*?^\};",
    }.items():
        (found,) = re.findall(pattern, bridge, re.MULTILINE | re.DOTALL)
        records["vibeshine-priority/" + key] = digest(found.encode())
    return records


def dependencies():
    helper = ["codex-project-build"] if shutil.which("codex-project-build") else []
    tree = subprocess.check_output(
        [
            *helper,
            "cargo",
            "tree",
            "--offline",
            "--locked",
            "--target",
            "all",
            "-p",
            "amaterasu-shell",
            "--prefix",
            "none",
            "--edges",
            "normal,build",
            "--all-features",
            "--format",
            "{p}",
        ],
        cwd=ROOT,
        text=True,
    )
    packages = set()
    for row in tree.splitlines():
        name, version, *origin = (
            row.replace(" (proc-macro)", "").replace(" (*)", "").split()
        )
        if name == "amaterasu-shell":
            continue
        if origin:
            raise ValueError(f"the bootstrap depends on a non-registry package: {row}")
        packages.add(name + " " + version)
    if not packages:
        raise ValueError("could not read bootstrap dependencies")
    return sorted(packages)


def check(expected, current):
    changed = []
    for key in ("inputs", "dependencies"):
        a, b = expected[key], current[key]
        if isinstance(a, dict):
            changed.extend(k for k in set(a) | set(b) if a.get(k) != b.get(k))
        else:
            changed.extend(set(a) ^ set(b))
    if changed:
        raise ValueError(
            "the frozen launcher or its dependencies changed: "
            + ", ".join(sorted(changed))
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reference", type=Path, default=REFERENCE)
    parser.add_argument(
        "--snapshot", type=Path, help="write a new, separately reviewed baseline"
    )
    args = parser.parse_args()
    current = {"inputs": launcher_sources(), "dependencies": dependencies()}
    if args.snapshot:
        with args.snapshot.open("x", encoding="utf-8") as file:
            file.write(json.dumps(current, sort_keys=True, indent=2) + "\n")
        return
    check(json.loads(args.reference.read_bytes()), current)
    print(
        f"Verified {len(current['inputs'])} launch inputs and {len(current['dependencies'])} registry dependencies"
    )


if __name__ == "__main__":
    main()
