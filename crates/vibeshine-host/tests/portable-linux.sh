#!/bin/sh
# Run the real serve command in an unprivileged user namespace. Only the
# supplied binaries, fixture and system runtime are visible to the host.
set -eu
if [ "$#" -ne 4 ]; then
    echo "usage: sh portable-linux.sh MODULE_STATE CORE SESSION_FIXTURE MEDIA_ONLY_REJECTION_FIXTURE" >&2
    exit 2
fi
exec bwrap --unshare-all --die-with-parent --uid 0 --gid 0 \
    --ro-bind /usr /usr --symlink usr/bin /bin --symlink usr/lib /lib \
    --symlink usr/lib64 /lib64 --dev /dev --proc /proc --dir /var/lib \
    --dir /run --dir /trusted --perms 01777 --dir /tmp \
    --ro-bind "$1" /broker --ro-bind "$2" /core \
    --ro-bind "$3" /trusted/controller.so --ro-bind "$4" /trusted/observer.so \
    --clearenv --setenv PATH /usr/bin --setenv STREAMING_WEB_DIR /web \
    --setenv STREAMING_TEST_PORTABLE_PLUGIN /trusted/controller.so \
    --setenv STREAMING_TEST_PORTABLE_MEDIA /trusted/observer.so \
    /usr/bin/python3 -I -B - <<'PY'
import hashlib
import json
from pathlib import Path
import shutil
import signal
import subprocess
import time

library = Path("/trusted/controller.so")
observer = Path("/trusted/observer.so")
print("Portable fixture SHA-256", hashlib.sha256(library.read_bytes()).hexdigest())
Path("/web").mkdir()
Path("/web/index.html").write_text("<title>Fixture</title>")
shutil.copyfile(library, "/tmp/blocked.so")
Path("/trusted/alias.so").symlink_to(library)

def probing(pid):
    # Readiness precedes the independent codec probes. Let them finish
    # opening the system GPU runtime before testing graceful shutdown.
    for name in Path(f"/proc/{pid}/task").glob("*/comm"):
        try:
            if name.read_text().startswith(("standard-codec", "pyrowave-offer")):
                return True
        except FileNotFoundError:
            pass  # The thread already retired.
    return False

def serve(index, paths, expected, refused, media=(), media_refused=0):
    options = [arg for path in paths for arg in ("--trusted-session-library", path)]
    options += [arg for path in media for arg in ("--trusted-media-library", "opus", path)]
    database = f"/tmp/pairing{index}.sqlite"
    log = Path(f"/tmp/stderr{index}")
    args = ["/core", "serve", database, *options, "--init-port", str(49000 + index * 30)]
    with log.open("w") as output, subprocess.Popen(args, stderr=output) as proc:
        try:
            for _ in range(300):
                assert proc.poll() is None, log.read_text()
                if "Web console https://127.0.0.1" in log.read_text() and not probing(proc.pid):
                    break
                time.sleep(.05)
            else:
                raise TimeoutError(log.read_text())
            images = Path(f"/proc/{proc.pid}/maps").read_text()
            assert (str(library) in images) == expected
            assert "/tmp/blocked.so" not in images
            if observer not in paths:
                assert str(observer) not in images
        finally:
            if proc.poll() is None:
                proc.send_signal(signal.SIGINT)
                try:
                    proc.wait(timeout=30)
                except subprocess.TimeoutExpired:
                    proc.kill()
    assert proc.returncode == 0, (proc.returncode, log.read_text())
    logs = [json.loads(line) for path in Path(database + ".logs").glob("log-*.jsonl")
            for line in path.read_text().splitlines()]
    blocked = [entry for entry in logs if entry["message"] == "Could not load a trusted session library"]
    skipped = [entry for entry in logs if entry["message"] == "Could not register a trusted media library"]
    assert len(blocked) == refused, blocked
    assert len(skipped) == media_refused, skipped
    assert all(entry["reason"] and entry["outcome"] for entry in blocked + skipped)
    if observer in paths:
        assert blocked[0]["reason"] == "The library exposes no session callbacks", blocked
        assert blocked[0]["audit_id"] is None
        receipts = [entry for entry in logs if entry.get("audit_id") == 8702]
        assert len(receipts) == 1, receipts
        assert receipts[0]["operation"] == "provider.cleanup"
        assert receipts[0]["plugin"] == "vibeshine-host.session.1"
        assert receipts[0]["reason"] == "The optional final report could not be written"
    print("PASS", options, "loaded", expected, "refused", refused + media_refused)

with subprocess.Popen(["/broker", "protect-core", "0"]) as broker:
    try:
        for _ in range(100):
            assert broker.poll() is None
            if Path("/run/vibeshine-protected/core.sock").is_socket():
                break
            time.sleep(.05)
        else:
            raise TimeoutError("Protected state broker did not start")
        serve(0, [], False, 0)
        serve(1, ["/tmp/blocked.so", "/trusted/alias.so"], False, 2)
        serve(2, [library], True, 0)
        serve(3, ["/tmp/blocked.so", library], True, 1)
        # Only the media flag was passed. No Opus provider has started.
        serve(4, [], False, 0, media=["/tmp/blocked.so", observer], media_refused=1)
        serve(5, [observer, library], True, 1)
    finally:
        broker.terminate()
PY
