"""Assemble Amaterasu releases without building or replacing the pinned v1 launcher."""

import argparse
import configparser
import json
from pathlib import Path
import re
import runpy
import shutil
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
V1 = ROOT / "qualification/frozen-v1/packaging/modules"
sys.path.insert(0, str(V1))
import release

PRODUCTION = ROOT / "qualification/production-v1"
SEED = Path("signed/vibeshine-core")
LAUNCHERS = {"linux": "vibeshine-core", "windows": "vibeshine-core.exe"}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def production_pins():
    pins_path = PRODUCTION / "pins.json"
    require(release.digest(pins_path) == runpy.run_path(str(PRODUCTION / "verify.py"))["PIN"],
            "production pin inventory changed")
    return json.loads(pins_path.read_bytes())


def verified_files(directory, platform):
    """Check the executable, the public root and every signed object before packaging."""
    pins = production_pins()
    exe = LAUNCHERS[platform]
    seed = directory / SEED
    for path in (directory, directory / "signed", seed, directory / exe, seed / "root.json"):
        require(not path.is_symlink(), f"unexpected link at {path}")
    require(release.digest(directory / exe) == pins[platform], "expected pinned production launcher")
    require(release.digest(seed / "root.json") == pins["root"], "unexpected trust anchor")
    members = release.verify_seed(seed, "x86_64-" + platform)
    if platform == "windows":
        layout = runpy.run_path(str(V1 / "tests/windows_layout.py"))
        layout["image_budget"](r"\Device\HarddiskVolume10\Program Files\Amaterasu",
                               [seed / "release.json"])
    _, signed = release.read_release(seed / "release.json")
    modules = {k: json.loads(v["signed"]) for k, v in signed.items()}
    require({"host.entry", "host.runtime", "host.core", "host.updates", "host.plugins",
             "host.encode", "host.audio", "host.input-devices", "host.ui",
             "host.pairing-policy"} <= modules.keys(), "incomplete host selection")
    require(modules["host.entry"]["kind"] == "entry" and
            modules["host.entry"].get("ready_on") == "serve", "unexpected activation contract")
    for name, publisher, contract, limit in (
        ("host.ui", "console", "web-console", 32 << 20),
        ("host.pairing-policy", "pairing", "pairing-capacity", 4096),
    ):
        m = modules[name]
        require(m["kind"] == "data" and m["publisher"] == publisher and not m["grants"]
                and 0 < m["size"] <= limit and any(
                    p["name"] == contract and p["major"] == 1 for p in m["provides"]),
                f"invalid {name} contract")
    links = {m["link"] for m in modules.values() if m["kind"] != "data" and m.get("link")}
    require(len(links) == 1, "incompatible native linkage")
    for mod in modules.values():
        for need in mod.get("requires", []):
            provider = modules.get(need["from"], {})
            require(any(p["name"] == need["name"] and p["major"] == need["major"]
                        and p["minor"] >= need["minor"] for p in provider.get("provides", [])),
                    f"incompatible interface required by {mod['id']}")
    files = {exe: directory / exe}
    files.update({(SEED / name).as_posix(): seed / name for name in sorted(members)})
    return files


def verify_linux_sockets(package):
    """Catch a provider path rename before shipping a Linux image or update."""
    seed = package / SEED
    _, signed = release.read_release(seed / "release.json")
    for name, unit, transport in (
        ("host.virtual-screen", "vibeshine2-virtual-capture.socket", "ListenSequentialPacket"),
        ("host.display-engine", "shared-pool/vibeshine2-core-control.socket", "ListenStream"),
    ):
        if name not in signed:
            continue
        config = configparser.ConfigParser(interpolation=None)
        config.read(ROOT / "packaging/linux" / unit)
        endpoint = config["Socket"][transport]
        obj = seed / "objects" / json.loads(signed[name]["signed"])["sha256"]
        require(endpoint.encode() in obj.read_bytes(), f"{name} does not use {unit} endpoint {endpoint}")


def native_changes(image, current, only=()):
    """Apply one coherent native build. Separate data and optional providers survive."""
    graph = json.loads((image / "graph.json").read_bytes())
    link = graph["link"]
    require(re.fullmatch("[0-9a-f]{64}", link), "invalid native build identifier")
    replacements, edits = {}, {}
    selected = set(only)
    require(len(selected) == len(only), "duplicate native module selection")
    require(all(current.get(name, {}).get("link") == link for name in selected),
            "individual replacements require the installed native build identifier")
    seen = set()
    for file, row in graph["files"].items():
        name = row["id"]
        require(name not in seen and re.fullmatch(r"[-A-Za-z0-9_.+]+", file)
                and file not in (".", ".."), "invalid native image")
        seen.add(name)
        if selected and name not in selected:
            continue
        old = current.get(name, {})
        require(old.get("publisher", "native") == "native", "wrong native publisher")
        path = image / file
        require(path.is_file() and not path.is_symlink(), f"missing image {file}")
        needs = [release.require(dep, "native") for dep in row["dependencies"]]
        needs.extend(r for r in old.get("requires", []) if r["name"] != "native")
        options = dict(file=file, link=link, requires=needs,
                       provides=old.get("provides", [release.export("native")]))
        if old.get("sha256") != release.digest(path) or any(
                old.get(k) != v for k, v in options.items()):
            replacements[name] = path
            edits[name] = options
    missing = (selected or {k for k, m in current.items() if m.get("link")}) - seen
    require(not missing, f"build omitted linked modules {sorted(missing)}")
    require(selected <= replacements.keys(), "requested module did not change")
    return replacements, edits


def compose(base, platform, output, sequence, keys, *, image=None, only=(), web=None, policy=None,
            renew=False):
    """Create both a differential offer and a complete seed with the same selection."""
    verified_files(base, platform)
    seed = base / SEED
    previous, signed = release.read_release(seed / "release.json")
    require(previous["sequence"] < sequence < 2**64, "release sequence must increase within u64")
    if renew:
        require(not (image or only or web or policy) and keys.keys() == {"release"},
                "renewal takes only the release authority and no changes")
    current = {k: json.loads(v["signed"]) for k, v in signed.items()}
    require(not output.exists(), "choose a new release directory")
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output.parent) as tmp:
        draft = Path(tmp)
        require(not only or image, "--only requires --image")
        changes, edits = native_changes(image, current, only) if image else ({}, {})
        if web:
            packed = draft / "console.bin"
            pack = runpy.run_path(str(ROOT / "sdk/modules/web-console/pack.py"))["pack"]
            packed.write_bytes(pack(web))
            if release.digest(packed) != current["host.ui"]["sha256"]:
                changes["host.ui"] = packed
        if policy and release.digest(policy) != current["host.pairing-policy"]["sha256"]:
            changes["host.pairing-policy"] = policy
        require(changes or renew, "no module changes")
        tree = draft / "release"
        package = tree / platform
        offer = tree / "offer"
        if renew:
            # Unlike a fresh-install refresh, a feed must advance its sequence.
            # Preserve every artifact endorsement, including its original version.
            release.issue(offer, previous["project"], previous["platform"], sequence,
                          previous["modules"], keys["release"])
        else:
            release.update(seed / "release.json", offer, keys, sequence, changes, edits=edits)
        release.reseed(seed, package / SEED, offer / "release.json")
        shutil.copy2(base / LAUNCHERS[platform], package / LAUNCHERS[platform])
        verified_files(package, platform)
        if platform == "linux" and image:
            verify_linux_sockets(package)
        tree.rename(output)
    return sorted(changes)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("platform", choices=LAUNCHERS)
    parser.add_argument("base", type=Path, help="previous signed package directory")
    commands = parser.add_subparsers(dest="action", required=True)
    commands.add_parser("verify")
    build = commands.add_parser("compose")
    build.add_argument("output", type=Path)
    build.add_argument("--sequence", type=int, required=True)
    build.add_argument("--key", action="append", required=True, metavar="ROLE=PEM")
    build.add_argument("--image", type=Path, help="native build directory with graph.json")
    build.add_argument("--only", action="append", default=[], metavar="ID",
                       help="select an existing compatible native module from the build (repeatable)")
    build.add_argument("--web", type=Path, help="built web directory")
    build.add_argument("--policy", type=Path, help="pairing capacity JSON")
    build.add_argument("--renew", action="store_true",
                       help="renew a current feed using only the release authority and a new sequence")
    args = parser.parse_args()
    if args.action == "verify":
        print("Verified", len(verified_files(args.base, args.platform)), "package files")
    else:
        changed = compose(args.base, args.platform, args.output, args.sequence,
                          release.keyring(args.key), image=args.image, only=args.only,
                          web=args.web, policy=args.policy, renew=args.renew)
        if args.renew:
            print("Renewed release metadata at sequence", args.sequence)
        else:
            print("Changed", *changed)


if __name__ == "__main__":
    main()
