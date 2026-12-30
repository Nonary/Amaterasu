"""Generate two signed test selections. No private keys leave the producer."""

import json
import runpy
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent
WIN = (ROOT / "amaterasu_host.dll").is_file()
if WIN:
    sys.path.insert(0, str(ROOT / "packaging/modules"))
import release

PROJECT = "amaterasu.host"
TARGET = "x86_64-windows" if WIN else "x86_64-linux"
DIST = ROOT / "dist" if WIN else Path("/dist")
IMAGE = ROOT / "amaterasu_host.dll" if WIN else Path("/input/libamaterasu_host.so")
TOOL = ROOT / "pack.py" if WIN else Path("/pack.py")
POLICY = "host.pairing-policy"
BASE = Path("base")
NEXT = Path("next")
UPDATE = Path("update")


def prepare():
    keys = {
        role: [release.Ed25519PrivateKey.generate()]
        for role in ("root", "release", "native", "console", "pairing")
    }
    release.save(BASE / "root.json", release.root(PROJECT, 1, keys))
    console = Path("console.bin")
    console.write_bytes(runpy.run_path(str(TOOL))["pack"](DIST))
    policy = Path("pairing.json")
    release.save(policy, dict(version=1, pending=2))
    definitions = {
        "host.entry": (
            IMAGE,
            dict(
                kind="entry",
                ready_on="serve",
                link=release.digest(IMAGE),
                provides=[release.export("native")],
                requires=[
                    release.require(POLICY, "pairing-capacity"),
                    release.require("host.ui", "web-console"),
                ],
            ),
        ),
        POLICY: (
            policy,
            dict(
                kind="data",
                publisher="pairing",
                grants=[],
                provides=[release.export("pairing-capacity")],
            ),
        ),
        "host.ui": (
            console,
            dict(
                kind="data",
                publisher="console",
                grants=[],
                provides=[release.export("web-console")],
            ),
        ),
    }
    if WIN:
        for short, filename, deps in [
            ("cxx", "libstdc++-6.dll", ["gcc", "pthread"]),
            ("gcc", "libgcc_s_seh-1.dll", ["pthread"]),
            ("pthread", "libwinpthread-1.dll", []),
        ]:
            definitions["runtime." + short] = (
                ROOT / filename,
                dict(
                    link=release.digest(IMAGE),
                    provides=[release.export("native")],
                    requires=[release.require("runtime." + d, "native") for d in deps],
                ),
            )
        definitions["host.entry"][1]["requires"].append(
            release.require("runtime.cxx", "native")
        )
    if not WIN and (IMAGE.parent / "graph.json").exists():
        graph = json.loads((IMAGE.parent / "graph.json").read_bytes())
        for filename, module in graph["files"].items():
            name = module["id"]
            path = IMAGE.parent / filename
            if name == "host.entry":
                assert path == IMAGE
                options = definitions[name][1]
            else:
                options = {"provides": [release.export("native")], "requires": []}
                definitions[name] = (path, options)
            options["link"] = graph["link"]
            options["requires"].extend(
                release.require(dep, "native") for dep in module["dependencies"]
            )
        print(f"Checking {len(graph['files'])} native images", flush=True)
    release.baseline(BASE, PROJECT, TARGET, definitions, keys)
    release.verify_seed(BASE, TARGET)
    changed = Path("changed") / policy
    release.save(
        changed,
        dict(
            version=1,
            pending=3,
            control=dict(label="Pending pairing requests", maximum=5),
        ),
    )
    release.update(
        BASE / "release.json",
        UPDATE,
        {k: keys[k] for k in ("pairing", "release")},
        2,
        {POLICY: changed},
    )
    assert list((UPDATE / "objects").iterdir()) == [
        UPDATE / "objects" / release.digest(changed)
    ]
    release.reseed(BASE, NEXT, UPDATE / "release.json")
    original, updated = (
        release.read_release(p / "release.json")[1] for p in (BASE, NEXT)
    )
    assert {k for k in original if original[k] != updated[k]} == {POLICY}


if __name__ == "__main__":
    prepare()
