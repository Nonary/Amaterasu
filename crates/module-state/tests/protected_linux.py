"""Exercise the production broker and pairing entry point in the test mount namespace."""
import base64
import contextlib
import hashlib
import json
import os
from pathlib import Path
import socket
import sqlite3
import stat
import struct
import subprocess
import sys
import time

SERVICE = 12001
OUTSIDER = 12002
VAULT = Path("/var/lib/vibeshine-protected/protected.sqlite")
SOCKET = Path("/run/vibeshine-protected/core.sock")
PAIRING = Path("/tmp/pairing.sqlite")


def account(uid):
    return {"user": uid, "group": uid, "extra_groups": []}


def run_core():
    return subprocess.run(
        ["/core", PAIRING, "127.0.0.1:0", "127.0.0.1:0", "127.0.0.1"],
        input=b"", capture_output=True, timeout=15, **account(SERVICE),
    )


def rpc(path, request):
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
        client.settimeout(3)
        client.connect(str(path))
        payload = json.dumps(request).encode()
        client.sendall(struct.pack(">I", len(payload)) + payload)
        with client.makefile("rb") as reply:
            size, = struct.unpack(">I", reply.read(4))
            return json.loads(reply.read(size))


@contextlib.contextmanager
def broker(*args):
    with subprocess.Popen(["/broker", *args]) as proc:
        try:
            yield proc
        finally:
            proc.terminate()


def ready(path, proc):
    for _ in range(250):
        assert proc.poll() is None, "broker exited before it accepted connections"
        if path.is_socket():
            try:
                with socket.socket(socket.AF_UNIX) as probe:
                    probe.connect(str(path))
                return
            except ConnectionRefusedError:
                pass
        time.sleep(.02)
    raise TimeoutError("broker did not start")


def probe(uid, expression):
    code = "from pathlib import Path\nimport socket\n" + expression
    return subprocess.run([sys.executable, "-I", "-c", code], capture_output=True, **account(uid))


def main():
    assert os.geteuid() == 0 and not VAULT.parent.exists() and not SOCKET.parent.exists()
    assert run_core().returncode != 0 and not PAIRING.exists()
    with broker("protect-core", str(SERVICE)) as proc:
        ready(SOCKET, proc)
        result = run_core()
        assert result.returncode == 0, result.stderr
        with sqlite3.connect(VAULT) as db:
            [(owner, key, bundle)] = db.execute("SELECT owner,key,value FROM module_records")
            assert owner == "builtin:vibeshine-core" and key.startswith("identities/")
        assert stat.S_IMODE(VAULT.parent.stat().st_mode) == 0o700
        assert stat.S_IMODE(VAULT.stat().st_mode) == 0o600 and VAULT.stat().st_uid == 0
        assert PAIRING.stat().st_uid == SERVICE
        assert bytes(json.loads(bundle)[2]) not in PAIRING.read_bytes()
        assert probe(SERVICE, f"Path({str(VAULT)!r}).read_bytes()").returncode != 0
        assert probe(OUTSIDER, f"socket.socket(socket.AF_UNIX).connect({str(SOCKET)!r})").returncode != 0
        # Even if the service account relaxes its own socket mode, peer UID is checked.
        os.chmod(SOCKET, 0o666)
        denied = probe(OUTSIDER,
            f"s=socket.socket(socket.AF_UNIX); s.connect({str(SOCKET)!r}); assert s.recv(1)==b''")
        assert denied.returncode == 0, denied.stderr
        assert subprocess.run(["/broker", "protect-core", str(SERVICE)], capture_output=True).returncode != 0
        assert run_core().returncode == 0
    with broker("protect-core", str(SERVICE)) as proc:
        ready(SOCKET, proc)
        assert run_core().returncode == 0
        with sqlite3.connect(VAULT) as db:
            assert db.execute("SELECT value FROM module_records").fetchall() == [(bundle,)]
    # Grant a signed publisher namespace whose module ID also names the built-in.
    # Its endpoint accepts only protected operations scoped to that publisher.
    public = bytes.fromhex("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a")
    pem = Path("/tmp/publisher.pem")
    pem.write_text("-----BEGIN PUBLIC KEY-----\n" +
                   base64.b64encode(bytes.fromhex("302a300506032b6570032100") + public).decode() +
                   "\n-----END PUBLIC KEY-----\n")
    owner = f"publisher:{hashlib.sha256(public).hexdigest()}:vibeshine-core"
    endpoint = SOCKET.parent / (hashlib.sha256(owner.encode()).hexdigest() + ".sock")
    with broker("protect-module", str(SERVICE), "vibeshine-core", pem) as proc:
        ready(endpoint, proc)
        def as_service(request):
            result = subprocess.run([sys.executable, "-I", "/test.py", "rpc", endpoint],
                input=json.dumps(request).encode(), capture_output=True, timeout=5, **account(SERVICE))
            assert result.returncode == 0, result.stderr
            return json.loads(result.stdout)
        assert as_service({"SecretGet": {"key": key}}) == {"Ok": {"Value": None}}
        change = {"SecretExchange": {"key": key, "expected": None, "value": [42]}}
        assert as_service(change) == {"Ok": "Done"}
        assert as_service(change) == {"Err": "Conflict"}
        assert as_service({"SecretGet": {"key": key}}) == {"Ok": {"Value": [42]}}
        assert as_service({"Get": {"key": key}}) == {"Err": "Unavailable"}
        with sqlite3.connect(VAULT) as db:
            assert db.execute("SELECT value FROM module_records WHERE owner='builtin:vibeshine-core'").fetchone() == (bundle,)
    # An insecure file must be rejected before the broker can serve any requests.
    os.chmod(VAULT, 0o644)
    assert subprocess.run(["/broker", "protect-core", str(SERVICE)], capture_output=True).returncode != 0
    assert stat.S_IMODE(VAULT.stat().st_mode) == 0o644
    print("Protected TLS identity persisted across broker restarts; service and unrelated UID access restrictions passed.")


if __name__ == "__main__":
    if sys.argv[1:2] == ["rpc"]:
        print(json.dumps(rpc(Path(sys.argv[2]), json.load(sys.stdin))))
    else:
        main()
