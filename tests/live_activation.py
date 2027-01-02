"""Linux x64. Exercise the signed host through its HTTPS API and the frozen v1 supervisor."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
import http.client
import json
import os
from pathlib import Path
import random
import runpy
import shutil
import signal
import socket
import ssl
import struct
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
V1 = ROOT / "qualification/frozen-v1"
sys.path.insert(0, str(V1 / "packaging/modules"))
import release

wire = runpy.run_path(str(V1 / "packaging/modules/tests/wire.py"))


class Admin(wire["Admin"]):
    """Use the isolated profile's one-time codes for each owner-only mutation."""

    def __init__(self, address, context, codes):
        super().__init__(address, context)
        self.codes = codes

    def request(self, path, status=200, *, post=None):
        raw = super().request(path, status, post=post)
        if path == "/api/password" and post is not None:
            self.codes.extend(json.loads(raw)["ownerCodes"])
        return raw

    def call(self, path, payload=None, method=None):
        status, result = super().call(path, payload, method)
        if payload is None or payload.get("action") == "check":
            return status, result
        assert status == 428 and result["offline"] and self.codes, status
        with closing(http.client.HTTPSConnection(*self.address, context=self.context, timeout=8)) as conn:
            conn.request(method or "POST", path, json.dumps(payload), {
                "Cookie": self.cookie, "X-CSRF-Token": self.csrf,
                "Content-Type": "application/json",
                "X-Owner-Challenge": result["challenge"], "X-Owner-Code": self.codes.pop(),
            })
            response = conn.getresponse()
            return response.status, json.loads(response.read())


def cargo_dir(cwd):
    return Path(subprocess.check_output(["codex-project-build", "cargo-dir"], cwd=cwd, text=True).strip())


def wait_for(check, seconds=40):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        try:
            if result := check():
                return result
        except (ConnectionError, TimeoutError, ssl.SSLError):
            pass
        time.sleep(.15)
    raise TimeoutError(check)


def console(path, script):
    body = bytearray(b"WEB01\n")
    for name, data in [(b"index.html", b'<script src="/app.js"></script>'), (b"app.js", script)]:
        body.extend(struct.pack("<HI", len(name), len(data)) + name + data)
    path.write_bytes(body)


def exercise(root):
    keys = {role: [release.Ed25519PrivateKey.generate()]
            for role in ("root", "release", "console", "native", "pairing")}
    host = root / "vibeshine-core"
    seed = root / "signed" / host.name
    release.save(seed / "root.json", release.root("amaterasu.host", 1, keys))
    pin = release.digest(seed / "root.json")
    subprocess.run(["codex-project-build", "cargo", "build", "--locked", "-p", "amaterasu-shell"],
                   cwd=V1, check=True, env=dict(os.environ, AMATERASU_ROOT_SHA256=pin))
    shutil.copy2(cargo_dir(V1) / "debug/amaterasu-shell", host)
    entry = root / "entry.so"
    subprocess.run(["strip", "--strip-debug", "-o", entry,
                    cargo_dir(ROOT) / "debug/libamaterasu_host.so"], check=True)
    web = root / "ui.bin"
    console(web, b"first()")
    policy = ROOT / "updates/host.pairing-policy.json"
    release.baseline(seed, "amaterasu.host", "x86_64-linux", {
        "host.entry": (entry, dict(kind="entry", ready_on="serve", provides=[release.export("native")])),
        "host.ui": (web, dict(kind="data", publisher="console", grants=[], provides=[release.export("web-console")])),
        "host.pairing-policy": (policy, dict(kind="data", publisher="pairing", grants=[], provides=[release.export("pairing-capacity")]))
    }, keys)
    feed = root / "feed"
    config = root / "sources.json"
    config.write_text("{}")
    env = dict(PATH=os.environ["PATH"], HOME=str(root), XDG_STATE_HOME=str(root),
               STREAMING_MODULES=str(config), AMATERASU_RELEASE_FEED=str(feed))
    port = random.randrange(29000, 46000)
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", port + 1))
    log = root / "host.log"
    with log.open("wb") as output:
        proc = subprocess.Popen([host, "serve", "--portable", root / "state", "--init-port", str(port)],
                                env=env, cwd=root, stderr=output, stdout=output, start_new_session=True)

    codes = []

    def connect():
        assert proc.poll() is None, proc.returncode
        if f"127.0.0.1:{port + 1}" not in log.read_text(errors="replace"):
            return None
        addr = ("127.0.0.1", port + 1)
        ca = ssl.get_server_certificate(addr, timeout=2)
        ctx = ssl.create_default_context(cadata=ca)
        ctx.check_hostname = False
        return Admin(addr, ctx, codes)

    def row():
        state = admin.get(admin.route)
        if state["busy"] or state["report"] is None:
            return None
        assert not state["error"], state
        return next(m for m in state["report"]["modules"] if m["id"] == "amaterasu.host")

    def install(base, number, changes):
        release.update(base, root / str(number), keys, number, changes, objects=[seed / "objects"])
        if feed.exists():
            shutil.rmtree(feed)
        shutil.copytree(root / str(number), feed)
        response = admin.call(admin.route, dict(action="update", id="amaterasu.host"))
        assert response[0] == 200, response

    try:
        admin = wait_for(connect)
        admin.login()
        assert wait_for(row)["deployment"]["running"] == "1"
        assert admin.request("/app.js") == b"first()"
        baseline = seed / "release.json"
        console(web, b"second()")
        assert admin.get("/api/config")["pairing_max_pending"] == 2
        stripped = root / "policy.json"
        stripped.write_text(json.dumps(dict(version=1, pending=1)))
        install(baseline, 2, {"host.ui": web, "host.pairing-policy": stripped})
        active = wait_for(row)
        assert active["deployment"]["running"] == "2" and not active["deployment"]["restart"], active
        assert admin.request("/app.js") == b"second()"
        assert log.read_bytes().count(b"Web console https://") == 1
        assert "pairing_max_pending" not in admin.get("/api/config")
        print("Console and pairing policy hot swap passed", flush=True)
        web.write_bytes(b"invalid")
        last = root / "2/release.json"
        install(last, 3, {"host.ui": web})
        active = wait_for(row)
        assert active["deployment"]["failed"] == 3 and active["deployment"]["running"] == "2", active
        assert admin.request("/app.js") == b"second()"
        print("Invalid data rollback passed", flush=True)
        assert admin.call(admin.route, dict(action="rollback", id="amaterasu.host"))[0] == 200
        assert wait_for(row)["deployment"]["running"] == "1"
        assert admin.request("/app.js") == b"first()"
        assert log.read_bytes().count(b"Web console https://") == 1
        assert admin.get("/api/config")["pairing_max_pending"] == 2
        print("Live operator rollback passed", flush=True)
        # Change the native descriptor, then fail a later entry before readiness.
        with entry.open("ab") as image:
            image.write(b"native release 4")
        cert = subprocess.check_output([
            "openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-subj",
            "/CN=local-test", "-keyout", root / "device.key", "-days", "1"
        ], stderr=subprocess.DEVNULL)
        assert admin.call("/api/config", {"pairing_timeout_seconds": 15}, "PATCH")[0] == 200
        path = f"/pair?uniqueid=localtest&phrase=getservercert&salt={1:032x}&clientcert={cert.hex()}"
        with ThreadPoolExecutor(1) as pool:
            exchange = pool.submit(wire["request"], port, path)
            requests = wait_for(lambda: admin.get("/api/pairing/pending")["requests"])
            install(baseline, 4, {"host.entry": entry})
            staged = wait_for(row)
            assert staged["deployment"]["running"] == "1" and staged["deployment"]["restart"], staged
            # Wait through at least one activation tick while admission is held.
            time.sleep(2.5)
            assert admin.get("/api/pairing/pending")["requests"] == requests
            assert log.read_bytes().count(b"Web console https://") == 1
            assert exchange.result(timeout=20)[1].get("status_code") == "409"
        print("Outstanding pairing delayed native restart until expiry", flush=True)
        wait_for(lambda: log.read_bytes().count(b"Web console https://") >= 2)
        admin = wait_for(connect)
        admin.login()
        assert wait_for(row)["deployment"]["running"] == "4"
        print("Idle native trial passed", flush=True)
        bad = root / "bad.so"
        subprocess.run(["cc", "-shared", "-fPIC", "-x", "c", "-", "-o", bad], check=True,
                       input=b"int amaterasu_start_v1(const void *p, unsigned long n, _Bool (*ready)(void)){return 1;}")
        # The frozen store must reject replacement of a pending generation.
        # Both bad offers must fall back to the last ready host.
        with ThreadPoolExecutor(1) as pool:
            exchange = pool.submit(wire["request"], port, path.replace("localtest", "rollbacktest"))
            wait_for(lambda: admin.get("/api/pairing/pending")["requests"])
            for sequence in (5, 6):
                with bad.open("ab") as image:
                    image.write(bytes([sequence]))
                install(root / "4/release.json", sequence, {"host.entry": bad})
                staged = wait_for(row)
                assert staged["selected"] == "5", staged
                assert staged["deployment"]["running"] == "4" and staged["deployment"]["restart"], staged
                if sequence == 6:
                    assert staged["error"], staged
            assert exchange.result(timeout=20)[1].get("status_code") == "409"
        wait_for(lambda: log.read_bytes().count(b"Web console https://") >= 3)
        admin = wait_for(connect)
        admin.login()
        active = wait_for(row)
        assert active["deployment"]["running"] == "4" and active["deployment"]["failed"] == 5, active
        assert admin.call(admin.route, dict(action="update", id="amaterasu.host"))[0] == 200
        wait_for(lambda: log.read_bytes().count(b"Web console https://") >= 4)
        admin = wait_for(connect)
        admin.login()
        active = wait_for(row)
        assert active["deployment"]["running"] == "4" and active["deployment"]["failed"] == 6, active
        assert admin.request("/app.js") == b"first()"
        print("Second pending offer refused and both failed native trials restored the last successful host", flush=True)
    except BaseException:
        print(log.read_text(errors="replace")[-2800:], file=sys.stderr)
        raise
    finally:
        if proc.poll() is None:
            os.killpg(proc.pid, signal.SIGTERM)
            try:
                proc.wait(timeout=15)
            except subprocess.TimeoutExpired:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait()


if __name__ == "__main__":
    # Background test jobs can inherit SIG_IGN. The frozen supervisor requires
    # normal interactive stop handlers, including in data-only trial children.
    for sig in (signal.SIGINT, signal.SIGHUP, signal.SIGTERM):
        if signal.getsignal(sig) == signal.SIG_IGN:
            signal.signal(sig, signal.SIG_DFL)
    with tempfile.TemporaryDirectory() as directory:
        exercise(Path(directory))
