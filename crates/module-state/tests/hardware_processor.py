"""Opt in to the signed i915 VideoProc qualification. Requires libva and libdrm headers."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile


def compile_fixture(root, fixture, temp, artifacts):
    # Keep the fixture's native FFI independent of the module-state crate.
    # Reuse Cargo's exact SDK, broker and transitive dependencies, including
    # checkout-specific build paths when the project helper is installed.
    libraries = {}
    search = set()
    for row in artifacts:
        if row["reason"] != "compiler-artifact":
            continue
        for name in row["filenames"]:
            path = Path(name)
            if path.suffix in (".rlib", ".so"):
                search.add(path.parent)
                libraries[row["target"]["name"]] = path
            if row["target"]["name"] == "vibeshine-module-state":
                broker = row["executable"]
    obj = temp / "processor.o"
    flags = subprocess.check_output(["pkg-config", "--cflags", "libdrm", "libva-drm"], text=True).split()
    subprocess.run(["cc", "-Wall", "-Werror", "-fPIC", "-O2", *flags, "-c",
                    fixture / "processor.c", "-o", obj], check=True)
    args = [os.getenv("RUSTC", "rustc"), "--edition", "2024", "-C", "strip=debuginfo", "-C", "opt-level=2",
            "-C", f"link-arg={obj}", "-lva", "-lva-drm"]
    for directory in sorted(search):
        args.extend(["-L", f"dependency={directory}"])
    for name in ("vibeshine_module_state", "streaming_host_sdk"):
        args.extend(["--extern", f"{name}={libraries[name]}"])
    subprocess.run([*args, fixture / "mirror.rs", "-o", temp / "mirror"], check=True, cwd=root)
    return broker


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("node", help="operator-selected Intel i915 DRM render node")
    parser.add_argument("--runs", type=int, default=1, help="reuse the signed binary with fresh databases")
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("at least one run is required")
    if os.geteuid() == 0:
        parser.error("run as the worker user")
    tests = Path(__file__).resolve().parent
    root = tests.parents[2]
    cargo = ["codex-project-build", "cargo"] if shutil.which("codex-project-build") else ["cargo"]
    build = subprocess.check_output([*cargo, "build", "--release", "--offline", "--locked", "-p",
                                     "vibeshine-module-state", "--message-format=json-render-diagnostics"], cwd=root)
    with tempfile.TemporaryDirectory() as work:
        temp = Path(work)
        broker = compile_fixture(root, tests / "fixtures", temp, map(json.loads, build.splitlines()))

        def run(*command, **kwargs):
            return subprocess.run(command, cwd=work, check=True, timeout=30, **kwargs)

        run("openssl", "genpkey", "-algorithm", "ED25519", "-out", "key")
        run("openssl", "pkey", "-in", "key", "-pubout", "-out", "pub")
        operation = dict(interface="streaming.worker", major=1, operation="process")
        (temp / "manifest").write_text(json.dumps(dict(
            version=2, drivers=[], privileges=dict(level="user", required=[operation]))))
        run(broker, "package-worker", "mirror", "manifest", "./package")
        (temp / "message").write_bytes(run(broker, "signing-input", "fixture.gpu", "package",
                                          capture_output=True).stdout)
        run("openssl", "pkeyutl", "-sign", "-rawin", "-inkey", "key", "-in", "message", "-out", "sig")
        for index in range(args.runs):
            run(temp / "mirror", args.node, f"db-{index}",
                env={**os.environ, "STREAMING_RENDER_NODE": args.node})


if __name__ == "__main__":
    main()
