"""Exercise signed Root registration using the SDK's native_provider.

Run as an ordinary user. Linux --namespace adds a positive launch test with
namespace-local UID 0, no host privileges, no network and a disposable database.
Supply --host-test with the built core test binary for the live provider check.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import sqlite3
import subprocess
import sys
import tempfile


EXAMPLES = Path(__file__).resolve().parents[3] / "sdk/host" / "examples"


def namespace(program, directory, example=None):
    # Mount only the test inputs, Python runtime, libraries and disposable fixture.
    # The publisher signing key stays outside the launch namespace.
    command = [
        "bwrap", "--unshare-all", "--unshare-user", "--disable-userns",
        "--uid", "0", "--gid", "0", "--cap-drop", "ALL", "--clearenv",
        "--new-session", "--die-with-parent", "--dev", "/dev", "--proc", "/proc",
    ]
    for path in ["/usr/bin/python3", "/usr/lib", "/usr/lib64", "/lib", "/lib64"]:
        if Path(path).exists():
            command.extend(["--ro-bind", path, path])
    if example is not None:
        command.extend(["--tmpfs", "/tmp", "--ro-bind", example, "/native_provider",
                        "--setenv", "VIBESHINE_TEST_NATIVE_PROVIDER", "/native_provider"])
    return [*command, "--ro-bind", program, "/runner", "--bind", directory, "/fixture",
            "--remount-ro", "/", "--chdir", "/fixture", "--", "/runner"]


def exercise_host(directory, host_test, example):
    directory.mkdir()
    result = subprocess.run(
        [*namespace(host_test, directory, example), "signed_native_provider",
         "--ignored", "--nocapture", "--test-threads=1"],
        stdout=subprocess.PIPE, text=True, timeout=60, check=True,
    )
    print(result.stdout, end="")
    # Rust's test runner also succeeds when no test matched the filter.
    if not re.search(r"test result: ok\. [1-9]\d* passed", result.stdout):
        raise RuntimeError("No signed_native_provider host test passed")


def exercise(temp, broker, example, positive):
    directory = temp / "fixture"
    directory.mkdir()
    privileged = namespace(broker, directory) if positive else None
    graph = json.loads((EXAMPLES / "native_provider.json").read_text())
    manifest = json.loads((EXAMPLES / "native_provider.manifest.json").read_text())
    if sys.platform == "linux":
        graph["worker_account"] = dict(uid=65534, gid=65534)
    registration, = graph["providers"]
    package = registration["package"]
    assert registration["execution"] == "root"
    assert package == dict(id="example.native", pinned_key="plugin.pem",
                           signature="plugin.sig", executable="worker")
    assert manifest["privileges"]["level"] == "root"

    def run(*args, ok=True):
        result = subprocess.run(args, cwd=directory, capture_output=True, timeout=20)
        if result.returncode != (0 if ok else 1):
            raise RuntimeError((args, result.returncode, result.stderr.decode(errors="replace")))
        return result.stdout

    def cli(*args, native=False, ok=True):
        command = privileged if native else [broker]
        return run(*command, *args, ok=ok)

    def put(name, obj):
        (directory / name).write_text(json.dumps(obj), encoding="utf-8")

    def sign(key, name, settings):
        if not key.exists():
            run("openssl", "genpkey", "-algorithm", "ED25519", "-out", key)
        run("openssl", "pkey", "-in", key, "-pubout", "-out", "plugin.pem")
        put("manifest", settings)
        cli("package-worker", example, "manifest", "./" + name)
        (directory / "message").write_bytes(cli("signing-input", package["id"], name))
        run("openssl", "pkeyutl", "-sign", "-rawin", "-inkey", key,
            "-in", "message", "-out", "plugin.sig")
        (directory / name).replace(directory / "worker")

    def review():
        put("graph", graph)
        record, = json.loads(cli("review-interfaces", "db", "graph"))
        assert record["artifact"] == hashlib.sha256((directory / "worker").read_bytes()).hexdigest()
        return record

    def decision(record, action="approve"):
        fields = {k: record[k] for k in ("owner", "artifact", "scope", "revision")}
        put("choice", dict(fields, action=action, optional=[]))

    def approve(record):
        decision(record)
        cmd = ["approve-root", "db", "choice", "--accept-full-trust"]
        result = json.loads(cli(*cmd, native=True))
        approved, pin = result["review"], result["launch_pin"]
        assert approved["status"] == "approved" and re.fullmatch("[0-9a-f]{64}", pin)
        assert approved["revision"] == record["revision"] + 1
        cli(*cmd, native=True, ok=False)  # stale decision
        return approved, pin

    def launch(pin=None, expected=None, *, native=positive, muted=False):
        # run-interfaces can complete successfully with a blocked provider.
        # Check its startup record, including the verified publisher and revision.
        logs = directory / "db.logs"
        positions = {path: path.stat().st_size for path in logs.glob("log-*.jsonl")}
        flags = [] if pin is None else ["--trust-root-plugin", pin]
        cli("run-interfaces", "db", "graph", *flags, native=native)
        events = []
        for path in logs.glob("log-*.jsonl"):
            with path.open("rb") as stream:
                stream.seek(positions.get(path, 0))
                events.extend(json.loads(line) for line in stream if line.strip())
        starts = [(e["plugin"], e["message"]) for e in events
                  if e["message"].startswith("Native provider started at revision ")]
        if expected is None:
            assert not starts and any(e["level"] == "warn" for e in events), events
        elif muted:
            assert not starts and not any(e["level"] == "warn" for e in events), events
        else:
            message = "Native provider started at revision " + str(expected["revision"])
            assert starts == [(expected["owner"], message)], events

    key = temp / "publisher"
    for level in ["user", "admin"]:
        sign(key, level, dict(manifest, privileges={"level": level}))
        put("graph", graph)
        cli("review-interfaces", "db", "graph", ok=False)

    sign(key, "native", manifest)
    args = ["db", package["id"], "plugin.pem", "plugin.sig", "worker"]
    assert json.loads(cli("review-worker", *args))["status"] == "unsupported"
    cli("run", *args, ok=False)
    del registration["execution"]
    assert review()["status"] == "unsupported"
    launch()
    registration["execution"] = "root"
    package["updates"] = dict(version="1.0.0", repository="sample/updates", directory="updates")
    put("graph", graph)
    cli("review-interfaces", "db", "graph", ok=False)
    del package["updates"]
    pending = review()
    assert pending["status"] == "pending"
    assert pending["scope"].startswith("Native Root")
    launch()
    decision(pending)
    cli("decide-permissions", "db", "choice", ok=False)
    cli("approve-root", "db", "choice", "--accept-full-trust", ok=False)
    assert review()["status"] == "pending"
    print("Ordinary account cannot opt in by manifest, graph or local decision alone.")
    if not positive:
        return

    cli("approve-root", "db", "choice", native=True, ok=False)
    approved, pin = approve(pending)
    launch()
    launch("0" * 64)
    launch(pin, native=False)  # the startup pin cannot confer OS privileges
    launch(pin, approved)
    # A saved threshold suppresses ordinary Info records but keeps operational
    # warnings. An invalid threshold falls back to Info on the next invocation.
    for revision, level in enumerate(("off", "invalid"), start=1):
        blob = json.dumps([revision, {"min_log_level": level}]).encode()
        with sqlite3.connect(directory / "db") as db:
            db.execute("INSERT OR REPLACE INTO module_records VALUES (?, ?, ?)",
                       ("builtin:vibeshine-core", "config/v1", blob))
        launch(pin, approved, muted=level == "off")
        launch()
    # Even a matching startup argument cannot opt a sandbox registration in.
    del registration["execution"]
    assert review()["status"] == "unsupported"
    launch(pin)
    registration["execution"] = "root"
    put("graph", graph)
    reviews = json.loads(cli("list-permissions", "db"))
    active, = [r for r in reviews if r["status"] == "approved"]
    assert active["isolation"] == {"backend": "native", "active": 0}
    assert all("isolation" not in r for r in reviews if r["status"] == "unsupported")
    cli("run-interfaces", "db", "graph", "--trust-root-plugin", pin,
        "--trust-root-plugin", pin, native=True, ok=False)

    # The same worker and publisher have no authority over a changed graph.
    graph["hooks"][0]["timeout_ms"] += 1
    changed = review()
    assert changed["scope"] != approved["scope"] and changed["status"] == "pending"
    launch(pin)
    graph["hooks"][0]["timeout_ms"] -= 1
    sign(temp / "other", "foreign", manifest)
    changed = review()
    assert changed["owner"] != approved["owner"] and changed["status"] == "pending"
    launch(pin)
    sign(key, "replacement", dict(manifest, reuse="after_process_exit"))
    changed = review()
    assert changed["artifact"] != approved["artifact"] and changed["status"] == "pending"
    launch(pin)
    sign(key, "original", manifest)
    restored = review()
    assert restored["artifact"] == approved["artifact"]
    assert restored["status"] == "approved"
    decision(approved, "revoke")
    revoked = json.loads(cli("decide-permissions", "db", "choice"))
    assert revoked["status"] == "revoked"
    launch(pin)
    replacement, next_pin = approve(revoked)
    assert next_pin != pin
    launch(pin)
    launch(next_pin, replacement)
    # A pending deployment of the same artifact in another role must neither
    # inherit the approved role's pin nor prevent that provider from starting.
    graph["providers"].insert(0, dict(registration, interface="example.pending"))
    put("graph", graph)
    blocked, ready = json.loads(cli("review-interfaces", "db", "graph"))
    assert blocked["status"] == ready["status"] == "pending"
    assert blocked["scope"] != ready["scope"]
    approved_role, role_pin = approve(ready)
    launch(role_pin, approved_role)
    print("Namespace-local native startup, approval pinning, revocation and reapproval passed.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("broker", type=Path)
    parser.add_argument("native_provider", type=Path)
    parser.add_argument("--namespace", action="store_true", help="include rootless Linux launch checks")
    parser.add_argument("--host-test", type=Path, help="run the core test binary in a fresh namespace")
    args = parser.parse_args()
    if args.host_test and not args.namespace:
        parser.error("--host-test requires --namespace")
    if args.namespace and sys.platform != "linux":
        parser.error("--namespace requires Linux and Bubblewrap")
    if os.name == "nt":
        import ctypes
        elevated = ctypes.windll.shell32.IsUserAnAdmin()
    else:
        elevated = 0 in [os.getuid(), os.geteuid()]
    if elevated:
        parser.error("run with an ordinary, non-elevated account")
    host_test = args.host_test.resolve(strict=True) if args.host_test else None
    with tempfile.TemporaryDirectory() as temp:
        # The SDK feature matrix can replace Cargo's example between signing
        # runs. Re-sign the same input bytes when testing artifact restoration.
        example = Path(temp) / "sdk-example"
        shutil.copy(args.native_provider.resolve(strict=True), example)
        exercise(Path(temp), args.broker.resolve(strict=True), example, args.namespace)
        if host_test:
            exercise_host(Path(temp) / "host", host_test, example)
