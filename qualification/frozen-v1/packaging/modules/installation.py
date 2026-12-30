"""Preflight a sealed program tree without starting any of its executables."""

import json
import re
import subprocess
import sys

import release

LINUX = {
    "host": "vibeshine-core",
    "state": "vibeshine-module-state",
    "capture": "vibeshine-virtual-screen-capture",
    "desktop": "amaterasu-desktop",
    "seat-display": "amaterasu-seat-display",
    "pool": "amaterasu-vkms-pool",
    "control": "amaterasu-vkms-control",
}
WINDOWS = {
    "host": "vibeshine-core",
    "display": "amaterasu-display",
    "hdr": "amaterasu-remote-hdr",
    "seat": "amaterasu-seat",
}


def system_links(path, windows):
    if windows:
        info = subprocess.check_output(
            ["llvm-readobj", "--coff-imports", path], text=True
        )
        imports = {n.lower() for n in re.findall(r"(?im)^  Name: (.+\.dll)$", info)}
        allowed = {
            "advapi32.dll",
            "bcrypt.dll",
            "bcryptprimitives.dll",
            "kernel32.dll",
            "ntdll.dll",
            "userenv.dll",
            "ws2_32.dll",
            "vcruntime140.dll",
            "vcruntime140_1.dll",
            "ucrtbase.dll",
            "msvcrt.dll",
            "kernelbase.dll",
        }
        disallowed = {n for n in imports - allowed if not n.startswith("api-ms-win-")}
    else:
        info = subprocess.check_output(["readelf", "-Wd", path], text=True)
        imports = set(re.findall(r"\(NEEDED\)\s+Shared library: \[([^]]+)]", info))
        allowed = {
            "ld-linux-x86-64.so.2",
            "libgcc_s.so.1",
            "libc.so.6",
            "libm.so.6",
            "libdl.so.2",
            "librt.so.1",
            "libpthread.so.0",
        }
        disallowed = imports - allowed
    if not imports or disallowed:
        raise ValueError(
            f"unexpected launcher linkage in {path.name}: {sorted(disallowed)}"
        )
    return sorted(imports)


def signed_files(source, *, windows):
    """Every executable, root and byte is accounted for, including secondary services."""
    if source.is_symlink() or not source.is_dir():
        raise ValueError("expected an ordinary sealed installation")
    actual = set()
    for path in source.rglob("*"):
        if path.is_symlink() or not (path.is_file() or path.is_dir()):
            raise ValueError(f"unexpected link or special file: {path.name}")
        if path.is_file():
            actual.add(path.relative_to(source).as_posix())

    files = {}
    used = set()
    for role, name in (WINDOWS if windows else LINUX).items():
        seed = source / "signed" / name
        launcher = source / (name + (".exe" if windows else ""))
        pin = release.digest(seed / "root.json")
        trust = json.loads((seed / "root.json").read_bytes())
        if (
            pin.encode("ascii") not in launcher.read_bytes()
            or trust["project"] != "amaterasu." + role
        ):
            raise ValueError("wrong executable or signing project for " + name)
        keys = set().union(
            *(release.signing_keys(doc) for doc in release.trust_chain(seed))
        )
        if used & keys:
            raise ValueError("services cannot share project keys")
        used.update(keys)
        files[launcher.name] = launcher
        system_links(launcher, windows)
        platform = "x86_64-windows" if windows else "x86_64-linux"
        for item in sorted(release.verify_seed(seed, platform)):
            files["signed/" + name + "/" + item] = seed / item
        _, artifacts = release.read_release(seed / "release.json")
        required = {role + ".entry"}
        if role == "host":
            required.update(
                {
                    "host.ui",
                    "host.pairing-policy",
                    "host.release-client",
                    "host.enrollment",
                    "host.sessions",
                    "host.config",
                    "runtime.sdk",
                }
            )
            if windows:
                required.update(
                    {
                        "runtime.opus",
                        "runtime.avcodec",
                        "runtime.avutil",
                        "runtime.swscale",
                        "runtime.swresample",
                        "runtime.pyrowave",
                        "host.windows-startup",
                    }
                )
        elif role in ("desktop", "seat-display", "pool", "control"):
            required.add(role + ".program")
        if role == "pool":
            required.update({"pool.guard", "pool.quiesce"})
        if not required <= artifacts.keys():
            raise ValueError(f"incomplete signed package for {name}")
    if not windows:
        files["vibeshine-launch"] = source / "vibeshine-launch"
        system_links(files["vibeshine-launch"], False)
        if sys.platform == "linux" and any(
            not (path.stat().st_mode & 0o100)
            for item, path in files.items()
            if "/" not in item
        ):
            raise ValueError("a launcher is not executable")
    if files.keys() != actual:
        raise ValueError("unexpected file in signed installation")
    return files
