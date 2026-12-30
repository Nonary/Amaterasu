"""Service UID and root vault in a subordinate-ID mount and network namespace."""

import os
import shutil
import subprocess
import sys
import time
from pathlib import Path


def main():
    assert Path(__file__) == Path("/scripts/account.py") and os.geteuid() == 0
    assert os.environ["HOME"] == "/home/test" and not Path("/etc/shadow").exists()
    assert len(Path("/proc/self/uid_map").read_text().strip().splitlines()) > 1
    # In this namespace /tmp and /home/test live on private tmpfs.
    Path("/tmp").chmod(0o1777)
    os.chown("/home/test", 1000, 1000)
    Path("/tmp/state").mkdir(mode=0o700)
    os.chown("/tmp/state", 1000, 1000)
    offer = Path("/tmp/offers")
    for label in ("three", "host.frame-limiter"):
        shutil.copytree(Path("/feeds") / label, offer / label)
    for p in [offer, *offer.rglob("*")]:
        p.chmod(0o755 if p.is_dir() else 0o644)
    app = Path("/usr/local/libexec/vibeshine2")
    import runpy

    runpy.run_path("/scripts/vkms.py")["exercise"](app, Path("/feeds"), 1000)
    with subprocess.Popen(
        [app / "vibeshine-module-state", "protect-core", "1000"]
    ) as broker:
        try:
            addr = Path("/run/vibeshine-protected/core.sock")
            for _ in range(300):
                if addr.is_socket() and addr.stat().st_uid == 1000:
                    break
                assert broker.poll() is None
                time.sleep(0.02)
            assert addr.stat().st_uid == 1000 and addr.stat().st_mode & 0o777 == 0o600
            assert Path("/var/lib/vibeshine-protected").stat().st_uid == 0
            # A different UID gets no protected-state connection.
            subprocess.run(
                [
                    sys.executable,
                    "-I",
                    "-B",
                    "-c",
                    "import socket\ntry: socket.socket(socket.AF_UNIX).connect('/run/vibeshine-protected/core.sock')\nexcept PermissionError: raise SystemExit(0)\nraise SystemExit(1)",
                ],
                user=1001,
                group=1001,
                extra_groups=[],
                check=True,
            )
            subprocess.run(
                [sys.executable, "-I", "-B", "/scripts/trial.py", *sys.argv[1:]],
                user=1000,
                group=1000,
                extra_groups=[],
                env=dict(os.environ, XDG_STATE_HOME="/tmp/state"),
                check=True,
                timeout=150,
            )
            assert Path("/tmp/core.sqlite").stat().st_uid == 1000
            (record,) = Path("/tmp/state/vibeshine2/generations").glob(
                "*/vibeshine-core/selection.json"
            )
            assert record.stat().st_uid == 1000
            assert (
                Path("/var/lib/vibeshine-protected/protected.sqlite").stat().st_uid == 0
            )
            assert broker.poll() is None
        finally:
            broker.terminate()
            try:
                broker.wait(timeout=5)
            except subprocess.TimeoutExpired:
                broker.kill()
                raise


if __name__ == "__main__":
    main()
