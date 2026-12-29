"""Exercise the real operator CLI with a throwaway publisher and SDK state_worker."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile


def operation(name, interface="streaming.worker"):
    return dict(interface=interface, major=1, operation=name)


def exercise(directory, broker, worker):
    def run(*args, ok=True):
        child = subprocess.run(args, cwd=directory, capture_output=True, timeout=20)
        if ok != (child.returncode == 0):
            raise RuntimeError((args, child.returncode, child.stderr.decode()))
        return child.stdout

    def cli(*args, **options):
        return run(broker, *args, **options)

    def put(name, data):
        (directory / name).write_text(json.dumps(data))

    def sign(label, request=None, key="key", module="test.policy", version=2):
        if request is None:
            cli("package-worker", worker, "./" + label)
        else:
            manifest = dict(version=version, drivers=[], privileges=request)
            (directory / "manifest").write_text(json.dumps(manifest, indent=2))
            cli("package-worker", worker, "manifest", "./" + label)
        message = cli("signing-input", module, label)
        digest = hashlib.sha256((directory / label).read_bytes()).digest()
        assert message == b"vibeshine.native-state-worker.v1\n" + module.encode() + b"\n" + digest
        (directory / "signing").write_bytes(message)
        run("openssl", "pkeyutl", "-sign", "-rawin", "-inkey", key,
            "-in", "signing", "-out", label + ".sig")
        return [module, key + ".pub", label + ".sig", label]

    def decide(record, action="approve", optional=(), ok=True):
        decision = {k: record[k] for k in ("owner", "artifact", "scope", "revision")}
        put("choice", dict(decision, action=action, optional=optional))
        result = cli("decide-permissions", "db", "choice", ok=ok)
        if ok:
            return json.loads(result)

    def count():
        with sqlite3.connect(directory / "db") as db:
            rows = db.execute("SELECT value FROM module_records WHERE key='launches'").fetchall()
            return [int.from_bytes(row[0], "little") for row in rows]

    for key in ("key", "other"):
        run("openssl", "genpkey", "-algorithm", "ED25519", "-out", key)
        run("openssl", "pkey", "-in", key, "-pubout", "-out", key + ".pub")

    state = operation("state")
    request = dict(level="admin", required=[state], optional=[operation("settings")])
    args = sign("counter", request)
    # Publishing is exclusive. A failed publication must neither replace a
    # signed package nor leave a partial image behind.
    cli("package-worker", worker, "./counter", ok=False)
    assert not list(directory.glob(".vibeshine-package-*"))
    (directory / "manifest").write_text('{"version":3,"version":3,"drivers":[]}')
    cli("package-worker", worker, "manifest", "./bad", ok=False)
    assert not (directory / "bad").exists()
    info = json.loads(cli("inspect-worker", *args))
    assert info["artifact"] == hashlib.sha256((directory / "counter").read_bytes()).hexdigest()
    assert info["requires_approval"] and not (directory / "db").exists()
    # Inputs that fail before authentication must not create operator state.
    wrong_key = [args[0], "other.pub", *args[2:]]
    for command in ("review-worker", "purge"):
        cli(command, "db", *wrong_key, ok=False)
    put("graph", dict(providers=[], consumers=[]))
    assert json.loads(cli("lock-interfaces", "graph")) == {}
    cli("run-interfaces", "db", "graph", "--trust-root-plugin", "bad", ok=False)
    cli("run-interfaces", "db", "graph", "--unknown", ok=False)
    assert not (directory / "db").exists() and not (directory / "db.logs").exists()
    pending = json.loads(cli("review-worker", "db", *args))
    assert pending["status"] == "pending" and count() == []
    # Pass malformed and oversized choices as raw files so the binding
    # cannot normalize duplicate JSON fields or discard trailing bytes.
    fields = {k: pending[k] for k in ("owner", "artifact", "scope", "revision")}
    valid = json.dumps(dict(fields, action="approve", optional=[]))
    for invalid in ('{"action":"revoke",' + valid[1:], valid + " " * (128 * 1024)):
        (directory / "choice").write_text(invalid)
        cli("decide-permissions", "new.db", "choice", ok=False)
        assert not (directory / "new.db").exists()
        cli("decide-permissions", "db", "choice", ok=False)
    cli("run", "db", *args, ok=False)
    decide(pending, optional=[operation("protected")], ok=False)
    decide(pending, optional=[operation("settings")] * 2, ok=False)
    approved = decide(pending)
    assert approved["approved"] == [state]
    decide(pending, ok=False)
    cli("run", "db", *args)
    assert count() == [1]
    # Neither a changed publisher nor a different role inherits the grant.
    changed = sign("other-counter", request, "other")
    cli("run", "db", *changed, ok=False)
    protected = json.loads(cli("review-protected", "db", *args))
    assert protected["status"] == "unsupported"
    decide(protected, ok=False)
    cli("run-protected", "db", *args, ok=False)
    assert count() == [1]
    revoked = decide(approved, "revoke")
    cli("run", "db", *args, ok=False)
    assert revoked["approved"] == [] and count() == [1]
    decide(revoked)
    cli("run", "db", *args)
    assert count() == [2]
    root = sign("root", dict(level="root"))
    unsupported = json.loads(cli("review-worker", "db", *root))
    assert unsupported["status"] == "unsupported"
    decide(unsupported, ok=False)
    cli("run", "db", *root, ok=False)

    # The operator, not the publisher, decides which services require Admin.
    elevated = operation("create", "test.display")
    for level in ("user", "admin"):
        package = sign(level, dict(level=level, required=[state, elevated]))
        config = dict(admin_operations=[elevated], providers=[], consumers=[dict(
            package=dict(zip(("id", "pinned_key", "signature", "executable"), package)),
            grants=[elevated])])
        put("graph", config)
        review, = json.loads(cli("review-interfaces", "db", "graph"))
        assert (elevated in review["available"]) == (level == "admin")
        decide(review, ok=level == "admin")
        cli("run-interfaces", "db", "graph", ok=level == "admin")
        assert count() == ([2] if level == "user" else [3])
    assert len(json.loads(cli("list-permissions", "db"))) == 6
    # A compatible release runs with its own exact grant. A previously
    # unchecked option becoming required must leave that release usable.
    reduced = sign("reduced", dict(level="admin", required=[state]))
    renewed = json.loads(cli("review-worker", "db", *reduced))
    assert renewed["artifact"] != approved["artifact"]
    assert renewed["status"] == "approved" and renewed["approved"] == [state]
    cli("run", "db", *reduced)
    expanded = sign("expanded", dict(level="admin", required=[state, operation("settings")]))
    pending = json.loads(cli("review-worker", "db", *expanded))
    assert pending["status"] == "pending" and pending["previous_grants"] == [state]
    cli("run", "db", *expanded, ok=False)
    cli("run", "db", *reduced)
    assert count() == [5]
    decide(renewed, "revoke")
    cli("run", "db", *args, ok=False)
    decide(pending, ok=False)
    assert count() == [5]
    standard = sign("standard", module="test.standard")
    info = json.loads(cli("inspect-worker", *standard))
    assert not info["requires_approval"]
    current = json.loads(cli("review-worker", "db", *standard))
    assert current["private_defaults"] and current["status"] == "approved"
    assert current["approved"] == [operation("settings"), state]
    cli("run", "db", *standard)
    cli("run", "db", *standard)
    assert sorted(count()) == [2, 5]
    read = operation("file.read.profile")
    reader = sign("reader", dict(level="user", required=[read]), module="test.reader", version=3)
    assert json.loads(cli("inspect-worker", *reader))["requires_approval"]
    profile = directory / "profile.txt"
    profile.write_bytes(b"test")
    put("graph", dict(files=[dict(name="profile", path=str(profile), access="read")],
        providers=[], consumers=[dict(
            package=dict(zip(("id", "pinned_key", "signature", "executable"), reader)),
            grants=[])]))
    review, = json.loads(cli("review-interfaces", "db", "graph"))
    assert review["status"] == "pending" and review["files"] == {"profile": str(profile)}
    cli("run-interfaces", "db", "graph", ok=False)
    assert read in decide(review)["approved"]
    cli("run-interfaces", "db", "graph")
    assert sorted(count()) == [1, 2, 5]
    cli("purge", "db", *wrong_key, ok=False)
    assert sorted(count()) == [1, 2, 5]
    cli("purge", "db", *standard)
    assert sorted(count()) == [1, 5]
    cli("run", "db", *standard)
    assert sorted(count()) == [1, 1, 5]
    print("Worker signing, storage, named reads, graph approvals, updates, revocation and purge passed.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("broker", type=Path)
    parser.add_argument("state_worker", type=Path)
    args = parser.parse_args()
    if os.geteuid() == 0:
        parser.error("run as a non-root worker account")
    with tempfile.TemporaryDirectory() as temp:
        exercise(Path(temp), args.broker.resolve(strict=True), args.state_worker.resolve(strict=True))
