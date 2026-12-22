"""Exercise signed, separately compiled SDK plugins via the operator CLI."""
import hashlib
import json
import os
from pathlib import Path
import pwd
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time

broker, provider, consumer = [Path(p).resolve(strict=True) for p in sys.argv[1:]]


def run(*args, **kwargs):
    return subprocess.run(args, check=True, capture_output=True, **kwargs)


def check_worker_credentials(host_pid, uid, gid):
    pending = [host_pid]
    workers = set()
    while pending:
        pid = pending.pop()
        proc = Path("/proc") / str(pid)
        # Linux records children on the thread that spawned them. Serving
        # workers stay attached to their reaper after registration returns.
        for children in (proc / "task").glob("*/children"):
            try:
                pending.extend(children.read_text().split())
            except FileNotFoundError:
                # A setup thread may already have returned.
                continue
        if (proc / "cmdline").read_bytes().split(b"\0")[0] == b"/worker":
            fields = dict(line.split(":", 1) for line in (proc / "status").read_text().splitlines())
            assert list(map(int, fields["Uid"].split())) == [uid] * 4
            assert list(map(int, fields["Gid"].split())) == [gid] * 4
            assert not fields["Groups"].split()
            assert int(fields["CapEff"], 16) == 0
            workers.add(pid)
    assert len(workers) == 3, f"expected the active provider, outer layer and consumer, found {len(workers)}"


with tempfile.TemporaryDirectory() as temp:
    directory = Path(temp)
    def package(name, binary):
        key, pub, sig = [directory / (name + suffix) for suffix in (".key", ".pub", ".sig")]
        run("openssl", "genpkey", "-algorithm", "ED25519", "-out", key)
        run("openssl", "pkey", "-in", key, "-pubout", "-out", pub)
        message = directory / (name + ".input")
        message.write_bytes(run(broker, "signing-input", name, binary).stdout)
        run("openssl", "pkeyutl", "-sign", "-rawin", "-inkey", key, "-in", message, "-out", sig)
        return dict(id=name, pinned_key=pub.name, signature=sig.name, executable=str(binary))

    service = "example.virtual-display"
    registration = dict(package=package("sample.provider", provider), interface=service, major=1)
    grants = [dict(interface=service, major=1, operation=name) for name in ("create", "release")]
    plugin = dict(package=package("sample.consumer", consumer), grants=grants)
    config = dict(providers=[registration], consumers=[plugin])

    log_dir = directory / "state.db.logs"

    def log_position():
        return {path.name: path.stat().st_size for path in log_dir.glob("log-*.jsonl")}

    def new_records(position):
        records = []
        for path in sorted(log_dir.glob("log-*.jsonl")):
            with path.open("rb") as log:
                log.seek(position.get(path.name, 0))
                records.extend(json.loads(line) for line in log if line.strip())
        return records

    def matching(records, *, plugin=None, **fields):
        return [record for record in records
                if (plugin is None or record["plugin"].endswith(":" + plugin))
                and all(record.get(key) == value for key, value in fields.items())]

    def execute(success=True, message=None):
        path = directory / "session.json"
        path.write_text(json.dumps(config))
        position = log_position()
        result = subprocess.run([broker, "run-interfaces", directory / "state.db", path],
                                capture_output=True, text=True, timeout=25)
        assert (result.returncode == 0) == success, (result.returncode, result.stderr)
        if message:
            assert message in result.stderr, result.stderr
        return new_records(position)

    if os.geteuid() == 0:
        execute(False, "explicit worker_account")
        nobody = pwd.getpwnam("nobody")
        config["worker_account"] = dict(uid=nobody.pw_uid, gid=nobody.pw_gid)
    normal = execute()
    assert not normal, normal
    examples = broker.parent / "examples"
    layers = [dict(package=package(name, examples / "display_test_layer"), operations=["create"])
              for name in ("sample.outer", "sample.inner")]
    registration["layers"] = layers
    # The signed consumer signals readiness through its own state channel.
    # All three active workers stay alive while an elevated host inspects their credentials.
    probe = package("sample.scope-check", examples / "scope_test_consumer")
    config["consumers"] = [dict(package=probe, grants=grants)]
    path = directory / "session.json"

    def check_operation_scope(reason):
        with sqlite3.connect(directory / "state.db") as db:
            db.execute("DELETE FROM module_records WHERE key IN ('scope-check-ready', 'scope-check-continue')")
        path.write_text(json.dumps(config))
        position = log_position()
        with subprocess.Popen([broker, "run-interfaces", directory / "state.db", path],
                              stderr=subprocess.PIPE, text=True) as host:
            try:
                deadline = time.monotonic() + 10
                with sqlite3.connect(directory / "state.db") as db:
                    while not (ready := db.execute(
                            "SELECT owner FROM module_records WHERE key='scope-check-ready'").fetchone()):
                        assert host.poll() is None, host.stderr.read()
                        assert time.monotonic() < deadline, "consumer did not reach its scope check"
                        time.sleep(0.02)
                    if os.geteuid() == 0:
                        check_worker_credentials(host.pid, nobody.pw_uid, nobody.pw_gid)
                    db.execute("INSERT INTO module_records VALUES (?, 'scope-check-continue', ?)",
                               (ready[0], b"1"))
                _, diagnostics = host.communicate(timeout=10)
                assert host.returncode == 0, diagnostics
                records = new_records(position)
                assert len(matching(records, reason=reason)) == 1, records
                assert any("Calls to this operation are unavailable while its required layer is missing" in
                           (record.get("outcome") or "") for record in records), records
            finally:
                if host.poll() is None:
                    host.kill()

    layers[1]["package"]["drivers"] = [dict(id="test.missing-driver", requirement="required")]
    check_operation_scope("The host could not prepare this layer's driver dependencies")
    del layers[1]["package"]["drivers"]
    inner = layers[1]
    layers[1] = dict(package=package("sample.exits-before-announcement", Path("/usr/bin/true")),
                     operations=["create"])
    check_operation_scope("The layer worker closed its startup channel before sending a complete announcement")
    layers.append(layers[1])
    execute(False, "layer already registered for this operation")
    layers.pop()
    layers[1] = inner
    config["consumers"] = [dict(package=package("sample.layered-consumer",
                                              examples / "layered_display_test_consumer"), grants=grants)]
    layered = execute()
    assert len(matching(layered, plugin="sample.outer", operation="interface.retire")) == 1, layered
    assert any("The layer closed the channel before a complete reply arrived" in
               (record.get("reason") or "") for record in layered), layered
    assert any("This layer is unavailable for the rest of the session" in
               (record.get("outcome") or "") for record in layered), layered
    layers.append(layers[0])
    execute(False, "layer already registered for this operation")
    layers.pop()
    layers[1]["operations"] = ["unknown"]
    execute(False, "unknown or duplicate layer operation")
    layers[1]["operations"] = ["resize"]
    execute(False, "layer announcement differs")
    del registration["layers"]
    config["consumers"] = [plugin]
    recovery = broker.parent / "examples" / "recover_display_test_worker"
    config["consumers"] = [dict(package=package("sample.recovery", recovery), grants=grants)]
    recovered = execute()
    assert matching(recovered, plugin="sample.provider", operation="display.release", action="FailOperation",
                    message="Could not release the virtual display", reason="caller has no active display with that handle",
                    outcome="This request will not release a display."), recovered
    assert matching(recovered, plugin="sample.recovery", operation="display.restore", action="UseFallback",
                    message="Could not restore the previous virtual display", reason="The saved display handle is unavailable",
                    outcome="The consumer will request a replacement virtual screen."), recovered
    config["consumers"] = [plugin]
    plugin["grants"] = grants[:1]
    denied = execute()
    assert matching(denied, plugin="sample.consumer", operation="provider.cleanup", action="Degrade",
                    message="Could not release the virtual display",
                    reason="The host did not grant this plugin the requested operation",
                    outcome="The consumer cannot confirm release. Session teardown continues."), denied
    plugin["grants"] = grants
    registration["major"] = 2
    stopped = execute(False, "differs from its approved interface")
    assert matching(stopped, reason="provider announcement differs from its approved interface",
                    outcome="The interface session will stop before any consumers run."), stopped
    registration["major"] = 1
    config["providers"].append(registration)
    execute(False, "already registered")
    config["providers"].pop()
    config["providers"].clear()
    missing = execute(False)
    assert matching(missing, plugin="sample.consumer", operation="display.resolve", action="FailOperation",
                    message="Could not find a virtual display provider", reason="No provider is registered for this interface",
                    outcome="This consumer will not request a virtual screen."), missing
    stalled = broker.parent / "examples" / "stalled_display_test_provider"
    config["providers"] = [dict(package=package("sample.stalled", stalled), interface=service, major=1)]
    config["consumers"] = []
    graceful = execute()
    assert len(matching(graceful, reason="The simulated release failed after the helper exited")) == 1, graceful
    config["consumers"] = [plugin]
    timed_out = execute(False)
    assert matching(timed_out, reason="The worker did not exit within its shutdown deadline"), timed_out
    assert len(matching(timed_out, plugin="sample.stalled", operation="interface.retire", action="Degrade",
                        message="Lost interface example.virtual-display v1 during create", reason="The provider exchange timed out",
                        outcome="This provider is unavailable for the rest of the session. The host will not replay the call.")) == 1, timed_out
    # Exercise legacy defaults, an unavailable encoder, and granted transports
    # through the same verified-package and credential path used by providers.
    binary = broker.parent / "examples" / "streaming_test_worker"
    streaming = package("sample.streaming", binary)
    public = run("openssl", "pkey", "-pubin", "-in", directory / streaming["pinned_key"],
                 "-outform", "DER").stdout[-32:]
    owner = "publisher:" + hashlib.sha256(public).hexdigest() + ":sample.streaming"
    config["providers"] = []
    entry = dict(package=streaming, grants=[])
    config["consumers"] = [entry]
    with socket.socket(type=socket.SOCK_DGRAM) as udp, socket.socket() as tcp:
        udp.bind(("127.0.0.1", 0))
        tcp.bind(("127.0.0.1", 0))
        tcp.listen()
        udp.settimeout(2)
        tcp.settimeout(2)
        endpoints = [f"127.0.0.1:{s.getsockname()[1]}" for s in (udp, tcp)]
        for granted in (False, True):
            with sqlite3.connect(directory / "state.db") as db:
                db.execute("INSERT OR REPLACE INTO module_records VALUES (?, 'peers', ?)",
                           (owner, json.dumps([*endpoints, granted]).encode()))
            if granted:
                entry["media"] = dict(udp_peers=endpoints[:1], tcp_peers=endpoints[1:],
                                      encoder=dict(render_node="/dev/dri/renderD9999"))
            diagnostics = execute()
            if granted:
                assert matching(diagnostics, operation="encoder.provision"), diagnostics
        expected = bytes([0, 128, 255])
        assert [udp.recv(1500) for _ in range(3)] == [b"", expected, bytes([42]) * 1400]
        with tcp.accept()[0] as connection:
            connection.settimeout(2)
            with connection.makefile("rb") as received:
                assert received.read() == expected + bytes([42]) * 1400 + bytes([24]) * 70000
print("Signed plugin interface registration, typed create/release, grants, and failure paths passed.")
