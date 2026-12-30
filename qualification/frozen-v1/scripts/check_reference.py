"""Verify the archived inventories without rebuilding or fetching a program."""

import json
from pathlib import Path

import check_shell
import release_candidate

ROOT = Path(__file__).resolve().parents[1]
PINS = {
    "linux": "ccf962ebf0b38c3454a74de7abc25fec624ccc2a616dee132fb9f7a71dbf5712",
    "windows": "dd2f3526ead9ff08e80ba018af076b02cce91d45aed17731bf037abc561060fe",
}


def verify(platform, reference, inventory):
    if release_candidate.sha(reference) != PINS[platform]:
        raise ValueError("Original reference changed for " + platform)
    record = json.loads(reference.read_bytes())
    if record["platform"] != platform or record["format"] != 1:
        raise ValueError("Unexpected reference format")
    installed = record["deployment"]
    launchers = {k: v for k, v in installed.items() if "/" not in k}
    if launchers != release_candidate.ORIGINAL[platform]:
        raise ValueError("Original launcher hashes disagree")
    check_shell.check(record["launch"], inventory)
    print(
        f"{platform}: {len(launchers)} launcher hashes and {len(installed)} file records pinned"
    )


def main():
    inventory = {
        "inputs": check_shell.launcher_sources(),
        "dependencies": check_shell.dependencies(),
    }
    check_shell.check(json.loads(check_shell.REFERENCE.read_bytes()), inventory)
    print(
        f"Verified {len(inventory['inputs'])} launch inputs and {len(inventory['dependencies'])} dependencies"
    )
    for platform in PINS:
        verify(platform, ROOT / "reference" / platform / "reference.json", inventory)


if __name__ == "__main__":
    main()
