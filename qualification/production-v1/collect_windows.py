"""Collect the reachable Windows libraries using their actual PE import tables."""

import hashlib
import json
import re
import shutil
import subprocess
import sys
from pathlib import Path

fixed = {
    "amaterasu_host.dll": "host.entry",
    "streaming_abi.dll": "runtime.abi",
    "streaming_updates.dll": "host.updates",
    "libwinpthread-1.dll": "runtime.pthread",
    "libgcc_s_seh-1.dll": "runtime.gcc",
    "libstdc++-6.dll": "runtime.cxx",
    "sqlite3.dll": "runtime.sqlite",
}


def identity(name):
    if name.startswith("libaws_lc_"):
        return "runtime.crypto"
    if name.startswith("std-"):
        return "runtime.std"
    if name.startswith("streaming_host_"):
        return "host." + name[len("streaming_host_") : -4].replace("_", "-")
    return fixed[name]


def collect(work, mingw, ruststd, media):
    for file in media.glob("*.dll"):
        fixed[file.name.lower()] = "runtime." + file.name.split("-")[0].removeprefix(
            "lib"
        )
    out = work / "image"
    out.mkdir()
    target = work / "target/x86_64-pc-windows-gnu/release"
    (crypto,) = target.glob("build/aws-lc-sys/*/out/build/artifacts/*crypto.dll")
    files = {}
    pending = ["amaterasu_host.dll"]
    while pending:
        name = pending.pop()
        if name in files:
            continue
        (src,) = [
            d / name
            for d in (work, target, mingw, ruststd, crypto.parent, media)
            if (d / name).is_file()
        ]
        if src.is_symlink() or "/" in name or "\\" in name:
            raise ValueError(name)
        shutil.copyfile(src, out / name)
        imports = subprocess.check_output(
            ["llvm-readobj", "--coff-imports", src], text=True
        )
        deps = []
        for n in re.findall(r"(?im)^  Name: (.*\.dll)$", imports):
            key = n.lower()
            if key in fixed or key.startswith(
                ("std-", "libaws_lc_", "streaming_", "amaterasu_")
            ):
                deps.append(identity(key))
                pending.append(key)
        files[name] = {"id": identity(name), "dependencies": sorted(set(deps))}
    required = {
        "host.entry",
        "host.input",
        "host.encode",
        "host.runtime",
        "host.plugins",
        "runtime.avcodec",
        "runtime.avutil",
        "runtime.opus",
        "runtime.swscale",
    }
    missing = required - {x["id"] for x in files.values()}
    if missing:
        raise ValueError(f"missing native dependencies: {sorted(missing)}")
    cohort = hashlib.sha256(
        (work / "source/Cargo.lock").read_bytes()
        + b"windows-gnu-nightly-2026-08-20-release-v1"
    ).hexdigest()
    (out / "graph.json").write_text(
        json.dumps({"link": cohort, "files": files}, indent=2) + "\n"
    )
    print("PE images", len(files))


if __name__ == "__main__":
    collect(*(Path(p) for p in sys.argv[1:]))
