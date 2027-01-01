"""Package the portable host. A linked development binary requires explicit opt-in."""
import argparse
import json
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
parser = argparse.ArgumentParser(description=__doc__)
source = parser.add_mutually_exclusive_group(required=True)
source.add_argument("--frozen", type=Path, help="verified Linux frozen package directory")
source.add_argument("--development", type=Path, help="linked development host, never for release")
parser.add_argument("--web", type=Path, default=ROOT / "web/dist")
parser.add_argument("--sdk", type=Path, default=ROOT / "sdk", help="setup tooling checkout")
parser.add_argument("output", type=Path)
parser.add_argument("--runtime-usr", type=Path, required=True,
                    help="clean x86-64 runtime /usr tree (see Streaming-SDK setup README)")
parser.add_argument("--compact-libs", type=Path, help="product libraries from SDK portable/compact.py")
args = parser.parse_args()
sys.path.insert(0, str(args.sdk / "modules/updates/linux"))
from bundle import build

files = {"launch": HERE / "launch", "icon.png": ROOT / "packaging/windows/setup/mark.png",
         "COPYING": ROOT / "COPYING", "LICENSE.md": ROOT / "LICENSE.md",
         "licenses/web.txt": ROOT / "web/LICENSE"}
private_libraries = {}
if args.frozen:
    sys.path.insert(0, str(ROOT / "packaging"))
    from frozen import SEED, release, verified_files, verify_linux_sockets
    verified = verified_files(args.frozen, "linux")
    verify_linux_sockets(args.frozen)
    seed = args.frozen / SEED
    _, modules = release.read_release(seed / "release.json")
    for envelope in modules.values():
        module = json.loads(envelope["signed"])
        if module["kind"] in ("entry", "library"):
            private_libraries[seed / "objects" / module["sha256"]] = module["file"]
    binaries = list(private_libraries)
    files.update({"host/" + k: v for k, v in verified.items()})
else:
    binaries = [args.development]
    files["host/vibeshine-core"] = args.development
    if not (args.web / "index.html").is_file():
        parser.error("Build the web console first")
    for path in args.web.rglob("*"):
        if path.is_file():
            files["web/" + path.relative_to(args.web).as_posix()] = path
# Reject older service-only releases before offering desktop installation.
if not any(b"--portable" in (data := p.read_bytes()) and b"--desktop-source" in data for p in binaries):
    parser.error("Host lacks portable desktop support. Produce a newer signed selection.")
product = json.loads((ROOT / "packaging/windows/setup/Product.json").read_text())
build(args.output, "Amaterasu", product["PackageVersion"], "Share your desktop with a paired client. Start the host manually and choose a screen each time.",
      files, {"launch", "host/vibeshine-core"}, ["launch", "--setup-check"],
      preview=bool(args.development), prerelease="-" in product["Version"],
      previous_preview=["2feec62427f43ef7bd6c4e8456bd6a340d96832e3e5f3462463121530746f396",
                        "4033bfb7f8bbe553304ceb46031e4e46599370a8a77e27066b927ae5c880fe8a"],
      runtime_usr=args.runtime_usr, compact_libs=args.compact_libs, private_libraries=private_libraries,
      scene=(HERE / "scene.py", ROOT / "packaging/windows/setup/landscape.jpg"))
