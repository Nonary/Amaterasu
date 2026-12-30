"""Validate the original executable and a separately pinned release offer."""

import argparse
import hashlib
import json
import re
import tarfile
from pathlib import Path

# The transport archive may be renewed, e.g. for expiring test envelopes.
# A new reference or archive pin must never silently replace the original PE/ELF.
ORIGINAL = {
    "linux": {
        "amaterasu-desktop": "d4b181feff1b3d6467ed01d4596707684e1734fdbffb1a852bf8c6a3410319ad",
        "amaterasu-seat-display": "831acc58315b5912ce1492da3527473e503d18cd74897121af7accc6afb48cb5",
        "amaterasu-vkms-control": "7408afcb34997225817e2a305f4d48ebdd9070277dbc413980ea8f85fa4fa781",
        "amaterasu-vkms-pool": "e1d60aed8ad4e55a43a634737b45a598d20d0255680b62a5a149dff0cff07037",
        "vibeshine-core": "9a8379e4384a592469f2e5d40262d3f4e85fd376d43236c14db3f49c52d26f7a",
        "vibeshine-launch": "18253bf751f25a7a294b7fde12ba632b0f7a89474ba3ed76e981aff50604b15d",
        "vibeshine-module-state": "f8b99066cd35f28582646be7abc29c48d98dfbd36a0ce552f62e57464bf8b02b",
        "vibeshine-virtual-screen-capture": "e00e081d8d7fd158041fe35d47d6b93ceccef5a17310edc58bd4ebbb782bc066",
    },
    "windows": {
        "amaterasu-display.exe": "f008a0ce90b7e2ca524bc293e5b5057fe099fc7872c2c907fcdc7402259c9564",
        "amaterasu-remote-hdr.exe": "fe0fcbd1a2106da6c66b1c0c5f413d7a4b3dc817e7a9a99fe002922f966165aa",
        "amaterasu-seat.exe": "8044e1767086409d173c20ba35103a4866ad0d6efbf5bcd287be446e4bae57bc",
        "vibeshine-core.exe": "0e2031c654f97ebfd758f70f947c50dab7cf9d52974e42d8bd544caa1cc30fcd",
    },
}


def sha(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def check_original(fixture, platform):
    package = fixture / "package"
    expected = ORIGINAL[platform]
    actual = {p.name: sha(p) for p in package.iterdir() if p.is_file()}
    if actual != expected:
        changed = sorted(
            k
            for k in expected.keys() | actual.keys()
            if expected.get(k) != actual.get(k)
        )
        raise ValueError(
            "The package differs from the original shell: " + ", ".join(changed)
        )
    print(f"Verified all {len(actual)} original {platform} launchers")


def unpack(archive, pin, revision, platform, output):
    if not re.fullmatch("[a-f0-9]{40}", revision):
        raise ValueError("Require a full commit SHA")
    if not re.fullmatch("[a-f0-9]{64}", pin) or sha(archive) != pin:
        raise ValueError("Missing or incorrect candidate digest")
    output.mkdir()
    with tarfile.open(archive, "r:gz") as bundle:
        seen = set()
        for item in bundle:
            if item.isdir() and item.name in ("candidate", "candidate/objects"):
                continue
            if (
                not item.isfile()
                or item.name in seen
                or not re.fullmatch(
                    r"candidate\.json|candidate/(release\.json|objects/[a-f0-9]{64})",
                    item.name,
                )
            ):
                raise ValueError("Unexpected candidate archive member")
            seen.add(item.name)
            bundle.extract(item, output, filter="data")
    meta = json.loads((output / "candidate.json").read_bytes())
    if meta["revision"] != revision or meta["platform"] != platform:
        raise ValueError("Wrong release commit or platform")
    changed = meta["changed"]
    if (
        not isinstance(changed, list)
        or not changed
        or not all(
            isinstance(key, str) and re.fullmatch("[a-z0-9][a-z0-9._-]*", key)
            for key in changed
        )
        or len(set(changed)) != len(changed)
    ):
        raise ValueError("Declare a nonempty, unique list of changed modules")
    if "host.pairing-policy" in changed or "pairing_limit" in meta:
        limit = meta.get("pairing_limit")
        if type(limit) is not int or not 1 <= limit <= 8:
            raise ValueError("Declare the expected pairing_limit from 1 through 8")
    offer = output / "candidate" / "release.json"
    graph = json.loads(json.loads(offer.read_bytes())["signed"])
    if graph["platform"] != "x86_64-" + platform:
        raise ValueError("Wrong signed platform")
    # The original launcher, not this outer transport check, verifies signatures.
    print(
        f"Testing {revision} on {platform}, bundle SHA-256 {pin}, offer SHA-256 {sha(offer)}, changes {changed}"
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--platform", choices=ORIGINAL, required=True)
    parser.add_argument("--fixture", type=Path, required=True)
    parser.add_argument("--archive", type=Path)
    parser.add_argument("--pin")
    parser.add_argument("--revision")
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    check_original(args.fixture, args.platform)
    if args.archive:
        if not (args.pin and args.revision and args.output):
            parser.error("provide --pin, --revision and --output with --archive")
        unpack(args.archive, args.pin, args.revision, args.platform, args.output)


if __name__ == "__main__":
    main()
