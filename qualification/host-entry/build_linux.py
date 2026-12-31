"""Build an isolated Linux qualification image from pinned production sources."""

import hashlib
import json
import os
import shutil
import subprocess
import sys
import tomllib
from pathlib import Path


def output(*command):
    return subprocess.check_output(command, text=True).strip()


def identity(name):
    if name == "libamaterasu_host.so":
        return "host.entry"
    if name.startswith("libstd-"):
        return "runtime.std"
    if name == "libamaterasu_sqlite.so":
        return "runtime.sqlite"
    if name.startswith("libaws_lc_"):
        return "runtime.crypto"
    if name == "libstreaming_abi.so":
        return "runtime.abi"
    if name == "libstreaming_updates.so":
        return "host.updates"
    if not name.startswith("libstreaming_host_"):
        raise ValueError(name)
    return "host." + name.removeprefix("libstreaming_host_").removesuffix(
        ".so"
    ).replace("_", "-")


def collect(build, destination, lock, sqlite, crypto):
    rust = Path(output("rustc", "--print", "target-libdir"))
    pending = ["libamaterasu_host.so"]
    destination.mkdir()
    files = {}
    while pending:
        name = pending.pop()
        if name in files:
            continue
        if "/" in name:
            raise ValueError(name)
        src = (rust if name.startswith("libstd-") else build) / name
        if name == "libamaterasu_sqlite.so":
            src = sqlite
        if name == crypto.name:
            src = crypto
        if not src.is_file():
            raise ValueError("missing " + name)
        binary = destination / name
        shutil.copyfile(src, binary)
        if not name.startswith("libstd-"):
            subprocess.run(["patchelf", "--set-rpath", "$ORIGIN", binary], check=True)
        dependencies = []
        for item in output("patchelf", "--print-needed", binary).splitlines():
            if "/" in item:
                raise ValueError("non-local dependency " + item)
            if item.startswith(
                ("libstreaming_", "libstd-", "libamaterasu_", "libaws_lc_")
            ):
                pending.append(item)
                dependencies.append(identity(item))
        files[name] = dict(id=identity(name), dependencies=sorted(dependencies))
    required = {
        "host.encode",
        "host.input-devices",
        "host.display-engine",
        "host.core",
        "host.runtime",
        "host.updates",
        "host.plugins",
        "runtime.abi",
        "runtime.std",
        "runtime.sqlite",
        "runtime.crypto",
    }
    missing = required - {module["id"] for module in files.values()}
    if missing:
        raise ValueError("not independently linked: " + str(missing))
    cohort = hashlib.sha256(
        output("rustc", "-vV").encode() + lock.read_bytes() + b"linux-default-release-v1"
    ).hexdigest()
    (destination / "graph.json").write_text(
        json.dumps(dict(link=cohort, files=files), indent=2) + "\n"
    )


def stage_source(stage):
    packages = [
        "host-runtime",
        "host-runtime/crates/core",
        "host-runtime/crates/module-state",
        "modules/web-console",
        "modules/updates",
        "host",
        "host-plugins",
        "host-plugins/services",
        "modules/device-output",
    ] + [
        "modules/host/" + p
        for p in "encode encode-truehdr encode-pyrowave priority input input-devices steam-library audio virtual-screen display-engine remote-sessions apollo-compat".split()
    ]
    stage.mkdir()
    for f in ["Cargo.toml", "Cargo.lock"]:
        shutil.copyfile(f, stage / f)
    for d in ["sdk", "src", "crates", "updates", "web/configs"]:
        if Path(d).is_dir():
            shutil.copytree(
                d,
                stage / d,
                ignore=shutil.ignore_patterns("target", ".git", "node_modules"),
            )
    for d in ["crates/host-entry"] + ["sdk/" + p for p in packages]:
        path = Path(d) / "Cargo.toml"
        s = path.read_text()
        if d == "crates/host-entry":
            s = s.replace('["cdylib"]', '["dylib"]')
        else:
            if "[lib]" in s:
                raise ValueError(f"Review new library configuration for {d}")
            s += '\n[lib]\ncrate-type = ["dylib"]\n'
        (stage / path).write_text(s)

    # One dylib must own every shared Rust dependency. New private edges
    # unify symbols, without changing external versions in the product lock.
    def shared(d, dependency, spec):
        f = stage / "sdk" / d
        with (f / "Cargo.toml").open("a") as file:
            file.write("\n[dependencies." + dependency + "]\n" + spec + "\n")
        lib = Path("sdk") / d / "src/lib.rs"
        shared_sources[lib] = (
            shared_sources.get(lib, lib.read_text())
            + "\nextern crate "
            + dependency.replace("-", "_")
            + ";\n"
        )

    shared_sources = {}
    shared("modules/host/priority", "streaming-host-sdk", "workspace = true")
    shared("modules/updates", "streaming-host-sdk", 'path = "../../host"')
    shared("host", "aws-lc-rs", 'version = "1.18"')
    shared("host", "libloading", 'version = "0.8.9"')
    shared("host", "libc", 'version = "0.2"')
    shared("host", "getrandom", 'version = "0.4"')
    shared("host", "tempfile", 'version = "3"')
    shared("host", "ed25519-dalek", 'version = "2.2"')
    shared("host", "hex", 'version = "0.4"')
    for lib, content in shared_sources.items():
        (stage / lib).write_text(content)
    abi = Path("sdk/abi/Cargo.toml")
    (stage / abi).write_text(
        abi.read_text().replace('["cdylib", "staticlib", "rlib"]', '["dylib"]')
    )


CARGO = (
    ["codex-project-build", "cargo"]
    if shutil.which("codex-project-build")
    else ["cargo"]
)


def registry(lock):
    return sorted(
        (p["name"], p["version"], p["source"], p.get("checksum"))
        for p in tomllib.loads(lock.read_text())["package"]
        if "source" in p
    )


def compile_host(package, environment, dependency, *options):
    events = subprocess.check_output(
        [
            *CARGO,
            "build",
            "--offline",
            "--locked",
            "--message-format=json-render-diagnostics",
            "-p",
            package,
            *options,
        ],
        env=environment,
        text=True,
    )
    (out,) = (
        Path(e["out_dir"])
        for e in map(json.loads, events.splitlines())
        if e["reason"] == "build-script-executed"
        and f"#{dependency}@" in e["package_id"]
    )
    return out


def build(work):
    work.mkdir()
    stage = work / "source"
    stage_source(stage)
    env = dict(os.environ)
    for k in (
        "RUSTFLAGS",
        "CARGO_ENCODED_RUSTFLAGS",
        "AWS_LC_SYS_STATIC",
        "LIBSQLITE3_SYS_USE_PKG_CONFIG",
        "SQLITE3_LIB_DIR",
        "SQLITE3_NO_PKG_CONFIG",
        "SQLITE3_STATIC",
    ):
        env.pop(k, None)
    # Use Cargo's own bundled SQLite and feature switches. Keep just one
    # implementation across the protected-state, core and SDK libraries.
    archive = (
        compile_host("vibeshine-module-state", env, "libsqlite3-sys") / "libsqlite3.a"
    )
    sqlite = work / "libsqlite3.so"
    subprocess.run(
        [
            "cc",
            "-shared",
            "-Wl,-soname,libamaterasu_sqlite.so",
            "-o",
            sqlite,
            "-Wl,--whole-archive",
            archive,
            "-Wl,--no-whole-archive",
            "-ldl",
            "-lpthread",
            "-lm",
        ],
        check=True,
    )
    env.update(
        CARGO_ENCODED_RUSTFLAGS=f"-Cprefer-dynamic\x1f--remap-path-prefix={work}=/amaterasu",
        CARGO_PROFILE_RELEASE_LTO="false",
        AWS_LC_SYS_STATIC="0",
        LIBSQLITE3_SYS_USE_PKG_CONFIG="1",
        SQLITE3_LIB_DIR=str(work),
        SQLITE3_NO_PKG_CONFIG="1",
        SQLITE3_STATIC="0",
    )
    manifest = ["--manifest-path", stage / "Cargo.toml"]
    target = work / "target"
    subprocess.run(
        [*CARGO, "tree", "--offline", *manifest, "-p", "amaterasu-host-entry"],
        env=env,
        stdout=subprocess.DEVNULL,
        check=True,
    )
    lock = stage / "Cargo.lock"
    if registry(lock) != registry(Path("Cargo.lock")):
        raise ValueError("external dependency drift")
    out = compile_host(
        "amaterasu-host-entry",
        env,
        "aws-lc-sys",
        *manifest,
        "--target-dir",
        target,
        "--lib",
        "--release",
    )
    (crypto,) = out.rglob("libaws_lc_*crypto.so")
    collect(target / "release", work / "image", lock, sqlite, crypto)


if __name__ == "__main__":
    build(Path(sys.argv[1]).resolve())
