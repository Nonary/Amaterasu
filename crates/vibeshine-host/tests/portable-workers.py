"""Load the same signed SDK controller worker through the C++ and V2 session components."""
import argparse
from contextlib import closing
import ctypes
import json
import os
from pathlib import Path
import runpy
import shutil
import sqlite3
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[3]
SDK = ROOT / "sdk/host"
host_tests = runpy.run_path(str(SDK / "portable/tools/check-hosts.py"))
check = host_tests["check"]
digest = host_tests["digest"]


def build(name, *args, directory=None):
    env = dict(os.environ)
    if directory:
        env["VIBESHINE_PORTABLE_WORKER_DIR"] = str(directory)
    helper = shutil.which("codex-project-build")
    command = ([helper] if helper else []) + [
        "cargo", "build", "--locked", "--message-format=json-render-diagnostics", *args
    ]
    result = subprocess.run(command, cwd=ROOT, env=env, check=True, stdout=subprocess.PIPE)
    for line in result.stdout.splitlines():
        artifact = json.loads(line)
        if artifact["reason"] == "compiler-artifact" and artifact["target"]["name"] == name:
            path = artifact["executable"] or next(
                path for path in artifact["filenames"] if path.endswith(".so")
            )
            return Path(path).resolve(strict=True)
    raise RuntimeError(f"No build output for {name}")


def check_unavailable(runtime, bridge, reason):
    handle = ctypes.c_void_p()
    status = runtime.vs_open(os.fsencode(bridge), ctypes.byref(handle))
    if handle:
        runtime.vs_close(handle, None)
        raise RuntimeError(f"The bridge unexpectedly accepted a worker ({reason})")
    if status != 3:  # VS_UNAVAILABLE
        raise RuntimeError(f"Unexpected status {status} opening a worker ({reason})")


def exercise(directory, legacy, v2):
    broker = build("vibeshine-module-state", "-p", "vibeshine-module-state", "--bin",
                   "vibeshine-module-state")
    # Verify a normal release-sized package inside the existing startup budget.
    worker = build("session_hooks", "--manifest-path", SDK / "Cargo.toml", "--release",
                   "--features", "worker", "--example", "session_hooks")
    runtime = ctypes.CDLL(str(build("streaming_portable", "--manifest-path",
                                    SDK / "portable/Cargo.toml", "--lib")))
    runtime.vs_open.argtypes = [ctypes.c_char_p, ctypes.POINTER(ctypes.c_void_p)]
    runtime.vs_close.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
    runtime.vs_open.restype = runtime.vs_close.restype = ctypes.c_int32
    bridge = build("portable_workers", "-p", "vibeshine-host", "--example", "portable_workers",
                   directory=directory)

    def run(*args, data=None):
        return subprocess.run(args, cwd=directory, check=True, timeout=20, input=data,
                              stdout=subprocess.PIPE).stdout

    def decide(review, action):
        decision = {k: review[k] for k in ("owner", "artifact", "scope", "revision")}
        (directory / "choice").write_text(json.dumps(dict(decision, action=action, optional=[])))
        return json.loads(run(broker, "decide-permissions", "records.db", "choice"))

    def verify(count):
        if any(digest(path) != original for path, original in originals.items()):
            raise RuntimeError("One of the signed deployment files or binaries changed")
        uri = (directory / "records.db").as_uri() + "?mode=ro"
        with closing(sqlite3.connect(uri, uri=True)) as db:
            rows = db.execute("SELECT value FROM module_records WHERE owner=? AND key='connections'",
                              (pending["owner"],)).fetchall()
        if [int(row[0]) for row in rows] != ([count] if count else []):
            raise RuntimeError(f"Expected {count} connections for the signed publisher")

    # Only a freshly built SDK sample and a disposable publisher enter this deployment.
    os.umask(0o077)
    shutil.copyfile(SDK / "examples/session_hooks.json", directory / "session.json")
    grants = [dict(interface="streaming.worker", major=1, operation=op)
              for op in ("state", "settings")]
    grants.append(dict(interface="streaming.session", major=1, operation="current"))
    manifest = dict(version=2, drivers=[], reuse="after_process_exit",
                    privileges=dict(level="user", required=grants))
    (directory / "manifest").write_text(json.dumps(manifest))
    run(broker, "package-worker", worker, "manifest", "./worker")
    (directory / "signing").write_bytes(run(broker, "signing-input", "example.controller", "worker"))
    key = run("openssl", "genpkey", "-algorithm", "ED25519")
    run("openssl", "pkey", "-pubout", "-out", "plugin.pem", data=key)
    run("openssl", "pkeyutl", "-sign", "-rawin", "-inkey", "/dev/stdin",
        "-in", "signing", "-out", "plugin.sig", data=key)
    del key

    files = [directory / name for name in ("worker", "plugin.pem", "plugin.sig", "session.json")]
    originals = {path: digest(path) for path in [worker, bridge, *files]}
    package = originals[directory / "worker"]
    # The permission watcher uses its own read-only connection. Let it read
    # while the worker commits its settings and counter, even on a busy disk.
    with closing(sqlite3.connect(directory / "records.db")) as db:
        db.execute("PRAGMA journal_mode=WAL").fetchone()
    pending, = json.loads(run(broker, "review-interfaces", "records.db", "session.json"))
    if (pending["artifact"] != package or pending["status"] != "pending" or pending["approved"]
            or pending["request"]["level"] != "user" or pending["request"].get("optional")
            or pending["request"]["required"] != grants):
        raise RuntimeError("Unexpected fixture review")
    check_unavailable(runtime, bridge, "pending")
    denied = decide(pending, "deny")
    if denied["status"] != "denied" or denied["approved"]:
        raise RuntimeError("Fixture denial failed")
    check_unavailable(runtime, bridge, "denied")
    verify(0)
    approved = decide(denied, "approve")
    if (approved["status"] != "approved" or len(approved["approved"]) != len(grants)
            or any(grant not in approved["approved"] for grant in grants)):
        raise RuntimeError("Unexpected worker grants")

    # An approval cannot make an unsigned package eligible. Restore the exact
    # signature before both host runs to check recovery on the next open.
    signature = directory / "plugin.sig"
    signed = signature.read_bytes()
    signature.write_bytes(b"")
    check_unavailable(runtime, bridge, "missing signature")
    signature.write_bytes(signed)
    verify(0)

    variable = "VIBESHINE_TEST_PORTABLE_WORKER"
    case = "PortableSession.SignedSessionWorker"
    check([legacy, "--gtest_color=no", f"--gtest_filter={case}"], variable, bridge,
          [f"[       OK ] {case} "])
    verify(1)
    case = "portable_signed_session_worker"
    check([v2, "--ignored", "--test-threads=1", "--color=never", case], variable, bridge,
          [f"::{case} ... ok", "test result: ok. 1 passed"])
    verify(2)

    revoked = decide(approved, "revoke")
    if revoked["status"] != "revoked" or revoked["approved"]:
        raise RuntimeError("Fixture revocation failed")
    check_unavailable(runtime, bridge, "revoked")
    verify(2)
    print(json.dumps(dict(worker_sha256=originals[worker], package_sha256=package,
                          bridge_sha256=originals[bridge], legacy_connections=1,
                          total_connections=2, revoked=True)))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--legacy", type=Path, required=True, help="test_component_portable_session")
    parser.add_argument("--v2", type=Path, required=True, help="streaming_host_core library test executable")
    args = parser.parse_args()
    if sys.platform != "linux" or os.geteuid() == 0:
        parser.error("run as a non-root Linux user")
    # Keep the test database away from concurrent build I/O. The broker's
    # permission watcher and callback deadlines still apply on every run.
    in_memory = not os.environ.get("TMPDIR") and os.access("/dev/shm", os.W_OK | os.X_OK)
    with tempfile.TemporaryDirectory(prefix="portable-workers-",
                                     dir="/dev/shm" if in_memory else None) as temp:
        exercise(Path(temp).resolve(), args.legacy.resolve(strict=True), args.v2.resolve(strict=True))
