"""Exercise only the native runner's private package. Never register an OS service."""

import importlib.util
import json
import subprocess
import time
from pathlib import Path

from windows_service import digest, event


def interrupt(host, feed, status):
    before = status()
    (store,) = (host.parent / "generations").rglob("selection.json")
    folder = store.parent
    assert not list(folder.glob(".stage-*"))
    with subprocess.Popen(
        [host, "generation", "stage", feed], stdout=subprocess.DEVNULL
    ) as child:
        try:
            deadline = time.monotonic() + 30
            while child.poll() is None and time.monotonic() < deadline:
                if any(any(d.iterdir()) for d in folder.glob(".stage-*")):
                    child.kill()
                    break
            else:
                raise AssertionError("missed staging window")
        finally:
            if child.poll() is None:
                child.kill()
        assert child.wait(timeout=10) != 0
    (draft,) = folder.glob(".stage-*")
    objects = len(list(draft.iterdir()))
    assert objects and status() == before and not draft.exists()
    event("interrupted-stage", draft_objects=objects, unchanged=True, cleaned=True)


def exercise(root, feeds):
    repo = Path(__file__).resolve().parents[3]
    host = root / "vibeshine-core.exe"
    display = root / "amaterasu-display.exe"
    hdr = root / "amaterasu-remote-hdr.exe"
    seat = root / "amaterasu-seat.exe"

    def inventory():
        return {
            p.relative_to(root).as_posix(): digest(p)
            for p in root.rglob("*")
            if p.is_file() and p.relative_to(root).parts[0] != "generations"
        }

    def run(*args, app=host, error=None):
        result = subprocess.run(
            [app, *args], check=False, capture_output=True, text=True, timeout=45
        )
        if error is None:
            result.check_returncode()
        else:
            assert result.returncode and error in result.stderr, result.stderr[:240]
        return result.stdout.strip()

    def status(*args, app=host):
        return json.loads(run("generation", *(args or ("status",)), app=app))

    initial = inventory()
    interrupt(host, feeds / "host.sessions", status)
    active = status()["active"]
    assert len(run("modules", "list").splitlines()) == len(active["modules"])
    assert status(app=hdr)["active"]["entry"] == "hdr.entry"
    original = status(app=display)["active"]
    assert original["entry"] == "display.entry"
    for sequence, case in ((2, 2), (3, 3), (4, 1)):
        pending = status("stage", feeds / f"attached-{sequence}", app=display)[
            "pending"
        ]
        assert pending["sequence"] == sequence
        # Only a signed test entry may be started. It prints its PID, never
        # registers with SCM, and does not interact with the display.
        with subprocess.Popen(
            [display], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True
        ) as proc:
            try:
                if case == 3:
                    try:
                        proc.wait(timeout=3)
                    except subprocess.TimeoutExpired:
                        proc.kill()
                    else:
                        raise AssertionError("missing unacknowledged trial")
                out, err = proc.communicate(timeout=15)
            finally:
                if proc.poll() is None:
                    proc.kill()
            assert f"pid={proc.pid} test={case}" == out.strip(), out[:150]
            assert (proc.returncode == 0) == (case == 1), err[:150]
        after = status(app=display)
        assert after["pending"] is None
        if case == 1:
            assert after["active"] == pending
            assert (
                status("rollback", "display.entry", app=display)["active"] == original
            )
        else:
            assert after["active"] == original and after["failed"] == sequence
        event(
            "attached",
            trial=sequence,
            ready=case == 1,
            interrupted=case == 3,
            active=after["active"]["sequence"],
            pid_matched=True,
        )

    spec = importlib.util.spec_from_file_location(
        "session_plugin", repo / "streaming-sdk/host/session_plugin.py"
    )
    plugin = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(plugin)
    assert not run("session-plugins", "check")
    plugin.install(
        host,
        feeds / "operator.zip",
        (feeds / "operator.pub").read_text().strip(),
        repo / "crates/multiuser/runtime/windows.json",
    )
    assert run("session-plugins", "check") == "multiuser"
    assert status(app=seat)["active"]["entry"] == "seat.entry"
    run("check", app=seat)
    event(
        "operator",
        abi=run("session-plugins", "abi"),
        seat=digest(seat),
        approval=digest(root / "session-plugins/multiuser.json"),
    )
    helper = root / "Amaterasu-Worker.ps1"
    saved = helper.read_bytes()
    helper.write_bytes(b"changed")
    run("session-plugins", "check", error="helper digest mismatch")
    helper.write_bytes(saved)
    plugin.remove(host, "multiuser")
    assert not run("session-plugins", "check") and status()["active"] == active
    run("check", app=seat)
    assert inventory() == initial
    event("operator-removed", altered_rejected=True, files=len(initial), unchanged=True)
