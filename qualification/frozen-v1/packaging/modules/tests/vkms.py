"""Use the system service entry with a private AF_UNIX socket and a fake display."""

import json
import os
import socket
import subprocess
import sys
import time
from pathlib import Path


def prepare(baseline, signing, feeds):
    import release
    from fixtures import change, keys

    def payload(role):
        return baseline / "signed" / ("amaterasu-vkms-" + role)

    seed = payload("control")
    base = seed / "release.json"
    _, records = release.read_release(base)
    old = seed / "objects" / json.loads(records["control.program"]["signed"])["sha256"]
    source = old.read_text()
    # Use upstream request parsing and lease handling on disposable files.
    assert source.count('  main "$@"') == 1
    program = feeds / "source/control"
    program.write_text(
        source.replace(
            '  main "$@"',
            '''
  [[ $1 == control && $# == 2 ]] || exit 2
  FAKE_CONFIGFS=1
  configure_paths /tmp/drm/config
  configure_lease_paths /tmp/drm/leases
  configfs_is_mounted() { return 0; }
  select_control_backend() { return 0; }
  control_connection "$2"''',
        )
    )
    key = keys(signing / "control")
    change(base, feeds / "control", key, 2, {"control.program": program})
    broken = feeds / "source/broken"
    broken.write_text("if [\n")
    change(base, feeds / "broken-control", key, 3, {"control.program": broken})
    change(
        base,
        feeds / "wrong-control",
        keys(signing / "pool"),
        4,
        {"control.program": program},
    )
    guard = feeds / "source/guard"
    guard.write_text('printf "verified\\n" > /tmp/pool-guard\n')
    start = feeds / "source/start"
    start.write_text(
        'test -f /tmp/pool-guard && printf "%s\\n" "$1" > /tmp/pool-event\n'
    )
    change(
        payload("pool") / "release.json",
        feeds / "pool",
        keys(signing / "pool"),
        2,
        {"pool.guard": guard, "pool.program": start},
    )


def exercise(directory, feeds, uid):
    assert os.geteuid() == 0 and Path.home() == Path("/home/test")
    control = directory / "amaterasu-vkms-control"
    owner = directory / "amaterasu-vkms-pool"

    def command(*args, good=True, program=control):
        r = subprocess.run(
            [program, *args],
            check=False,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=8,
        )
        assert (r.returncode == 0) == good, (args, r.stderr[-320:])
        return r.stdout

    def status():
        return json.loads(command("generation", "status"))

    def stage(name, good=True):
        command("generation", "stage", feeds / name, "control.program", good=good)

    command("check", program=owner)
    command("control", program=owner, good=False)
    command("start", good=False)
    command("control", good=False)  # fd 0 must be an AF_UNIX socket
    command("control", "0", good=False)
    original = status()["active"]
    stage("wrong-control", False)
    stage("control")
    command("check")
    assert status()["active"]["sequence"] == 2

    pool = Path("/tmp/drm/config/vibeshine-drm/vibeshine")
    port = pool / "connectors/Virtual-1"
    port.mkdir(parents=True)
    (pool / "enabled").write_text("1\n")
    (port / "drm_name").write_text("Virtual-8\n")
    (port / "status").write_text("2\n")
    (port / "requested_mode").write_text("0 0 0\n")
    with socket.socket(socket.AF_UNIX) as listener:
        address = "\0amaterasu-private-lease"
        listener.bind(address)
        listener.listen()
        listener.settimeout(5)
        started = time.monotonic_ns()
        with subprocess.Popen(
            [
                sys.executable,
                "-I",
                "-B",
                "-c",
                (
                    "import socket,sys; s=socket.socket(socket.AF_UNIX); s.settimeout(8); s.connect('\\0amaterasu-private-lease'); "
                    "s.sendall(b'claim Virtual-8 2560 1440 138000\\n'); "
                    "f=s.makefile('rb'); print(f.readline().decode().strip(),flush=True); "
                    "sys.stdin.readline(); s.shutdown(socket.SHUT_WR); print(f.readline().decode().strip())"
                ),
            ],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            user=uid if uid else None,
            text=True,
        ) as client:
            connection, _ = listener.accept()
            with (
                connection,
                subprocess.Popen(
                    [control, "control"], stdin=connection, stdout=connection
                ) as service,
            ):
                try:
                    assert client.stdout.readline() == "OK claimed Virtual-8\n"
                    assert (port / "status").read_text().strip() == "1"
                    assert (
                        port / "requested_mode"
                    ).read_text().strip() == "2560 1440 138000"
                    recorded = int(Path("/tmp/drm/leases/Virtual-1.owner").read_text())
                    assert recorded == uid
                    epoch = int(
                        os.getxattr(
                            "/tmp/drm/leases/Virtual-1.owner",
                            "user.vibeshine_capture_epoch",
                        ),
                        16,
                    )
                    assert started <= epoch <= time.monotonic_ns()
                    client.stdin.close()
                    assert client.stdout.readline() == "OK retired Virtual-8\n"
                    assert service.wait(timeout=5) == 0
                    assert client.wait(timeout=5) == 0
                finally:
                    for p in (service, client):
                        if p.poll() is None:
                            p.kill()
    assert (port / "status").read_text().strip() == "2"
    assert not Path("/tmp/drm/leases/Virtual-1.owner").exists()
    command("generation", "rollback", "control.program")
    stage("broken-control")
    command("check", good=False)
    assert status()["active"] == original and status()["failed"] == 3
    command("check")
    command("generation", "stage", feeds / "pool", program=owner)
    command("start", program=owner)
    assert Path("/tmp/pool-event").read_text() == "start\n"
    command("stop", program=owner)
    assert Path("/tmp/pool-event").read_text() == "stop\n"
    command("generation", "rollback", program=owner)
    assert (
        json.loads(command("generation", "status", program=owner))["active"]["sequence"]
        == 1
    )
    print(
        json.dumps(
            {
                "kind": "vkms",
                "simulation": True,
                "uid": recorded,
                "owner": "verified",
                "capture_epoch": epoch,
                "mode": [2560, 1440, 138000],
                "connector": "retired",
                "pool": "restored",
                "failed": 3,
            }
        ),
        flush=True,
    )
