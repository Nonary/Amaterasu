"""Authenticated control and wire checks shared by Linux and Windows trials."""

import http.client
import json
import runpy
import ssl
import threading
import time
import xml.etree.ElementTree as ET
from pathlib import Path


def event(kind, **kw):
    print(json.dumps(dict(kind=kind, **kw), sort_keys=True), flush=True)


def sha(data):
    import hashlib

    return hashlib.sha256(data).hexdigest()


sdk = (
    Path("/test-console.py")
    if Path(__file__).parent == Path("/scripts")
    else Path(__file__).resolve().parents[3]
    / "streaming-sdk/modules/web-console/test-host.py"
)
Console = runpy.run_path(str(sdk))["Console"]


class Admin(Console):
    def call(self, path, payload=None, method=None):
        conn = http.client.HTTPSConnection(
            *self.address, context=self.context, timeout=8
        )
        try:
            conn.request(
                method or ("GET" if payload is None else "POST"),
                path,
                None if payload is None else json.dumps(payload),
                {
                    "Cookie": self.cookie,
                    "X-CSRF-Token": self.csrf,
                    "Content-Type": "application/json",
                },
            )
            res = conn.getresponse()
            data = res.read()
            try:
                return res.status, json.loads(data)
            except ValueError:
                return res.status, {"size": len(data), "sha256": sha(data)}
        finally:
            conn.close()

    def get(self, path):
        code, body = self.call(path)
        assert code == 200, (path, code, body)
        return body


def wait_for_host(process, timeout=60):
    """Use the real TLS endpoint. Native codec reports can split a log line."""
    deadline = time.monotonic() + timeout
    last = None
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise RuntimeError(f"early exit {process.returncode}")
        try:
            return ssl.get_server_certificate(("127.0.0.1", 48984), timeout=1)
        except OSError as error:
            last = error
            time.sleep(0.1)
    raise TimeoutError("Moonlight HTTPS listener") from last


def request(port, path, ctx=None):
    conn = (
        http.client.HTTPSConnection("127.0.0.1", port, context=ctx, timeout=10)
        if ctx
        else http.client.HTTPConnection("127.0.0.1", port, timeout=25)
    )
    try:
        conn.request("GET", path)
        r = conn.getresponse()
        return r.status, ET.fromstring(r.read())
    finally:
        conn.close()


def original_device(admin, label, enrolled=None):
    devices = admin.get("/api/clients/list")["named_certs"]
    if enrolled is not None:
        uuid, tls = enrolled
        # Authenticate again on a fresh connection after every restart.
        status, info = request(48984, "/serverinfo", tls)
        assert status == 200 and info.findtext("PairStatus") == "1"
        assert len(devices) == 2
        (new,) = [d for d in devices if d["uuid"] == uuid]
        assert new["name"] == "Astra test"
        devices.remove(new)
        event(
            "enrolled",
            label=label,
            client=3,
            uuid=uuid,
            host=info.findtext("uniqueid"),
            pair_status=1,
        )
    (original,) = devices
    return original


def complete_enrollment(admin, label, certificate, salt, pin):
    """Finish the approved third exchange with the Gen 7 client protocol."""
    import hashlib
    import os

    from cryptography import x509
    from cryptography.hazmat.primitives import hashes, serialization
    from cryptography.hazmat.primitives.asymmetric import padding
    from cryptography.hazmat.primitives.ciphers import Cipher, algorithms, modes

    def exchange(command, payload):
        status, doc = request(48989, f"/pair?uniqueid=astra3&{command}={payload.hex()}")
        assert (status, doc.get("status_code"), doc.findtext("paired")) == (
            200,
            "200",
            "1",
        )
        return doc

    server = x509.load_pem_x509_certificate(certificate)
    client = x509.load_pem_x509_certificate(Path("astra-device3.pem").read_bytes())
    private = serialization.load_pem_private_key(
        Path("astra-device3.key").read_bytes(), None
    )
    key = hashlib.sha256(salt + pin.encode()).digest()[:16]
    cipher = Cipher(algorithms.AES(key), modes.ECB())

    def encrypt(blocks):
        ctx = cipher.encryptor()
        return ctx.update(blocks) + ctx.finalize()

    challenge = os.urandom(16)
    reply = exchange("clientchallenge", encrypt(challenge))
    decoder = cipher.decryptor()
    clear = (
        decoder.update(bytes.fromhex(reply.findtext("challengeresponse")))
        + decoder.finalize()
    )
    assert len(clear) == 48
    secret = os.urandom(16)
    message = hashlib.sha256(clear[32:] + client.signature + secret).digest()
    proof = exchange("serverchallengeresp", encrypt(message))
    signed = bytes.fromhex(proof.findtext("pairingsecret"))
    server.public_key().verify(
        signed[16:], signed[:16], padding.PKCS1v15(), hashes.SHA256()
    )
    assert (
        clear[:32]
        == hashlib.sha256(challenge + server.signature + signed[:16]).digest()
    )
    assert len(admin.get("/api/clients/list")["named_certs"]) == 1
    signature = private.sign(secret, padding.PKCS1v15(), hashes.SHA256())
    exchange("clientpairingsecret", secret + signature)
    tls = ssl.create_default_context(cadata=certificate.decode("ascii"))
    tls.check_hostname = False  # The approved certificate is the only trust anchor.
    tls.load_cert_chain("astra-device3.pem", "astra-device3.key")
    status, doc = request(48984, "/pair?uniqueid=astra3&phrase=pairchallenge", tls)
    assert (status, doc.get("status_code"), doc.findtext("paired")) == (200, "200", "1")
    (new,) = [
        d
        for d in admin.get("/api/clients/list")["named_certs"]
        if d["name"] == "Astra test"
    ]
    enrolled = new["uuid"], tls
    original_device(admin, label, enrolled)
    return enrolled


def pairing(admin, label, limit, *, enroll_third=False):

    pem = Path("device.pem").read_bytes().hex()
    results = {}
    third_certificate = []
    pin = "2451"

    def submit(i):
        distinct = Path(f"astra-device{i}.pem")
        leaf = distinct.read_bytes().hex() if distinct.is_file() else pem
        status, doc = request(
            48989,
            f"/pair?uniqueid=astra{i}&phrase=getservercert&salt={i:032x}&clientcert={leaf}",
        )
        if enroll_third and i == 3:
            third_certificate.append(bytes.fromhex(doc.findtext("plaincert")))
        results[i] = (status, doc.get("status_code"), doc.findtext("paired"))

    threads = []
    pending = lambda: admin.get("/api/pairing/pending")["requests"]
    for i in range(1, limit + 2):
        t = threading.Thread(target=submit, args=(i,), daemon=True)
        threads.append(t)
        t.start()
        for _ in range(120):
            attempts = pending()
            if len(attempts) == i or i in results:
                break
            time.sleep(0.015)
        event(
            "pair_request", label=label, n=i, pending=len(attempts), wire=results.get(i)
        )
        assert len(attempts) == min(i, limit)
    assert results[limit + 1] == (200, "409", "0"), results
    assert request(48989, "/serverinfo")[1].get("status_code") == "200"
    for r in attempts:
        assert (
            admin.call(
                "/api/pin", {"ticket": r["ticket"], "pin": pin, "name": "Astra test"}
            )[0]
            == 200
        )
    for t in threads:
        t.join(5)
    assert all(results[i] == (200, "200", "1") for i in range(1, limit + 1)), results
    assert pending() == []
    event("pair_closed", label=label, responses=results)
    if enroll_third:
        assert limit == 3
        (cert,) = third_certificate
        return complete_enrollment(admin, label, cert, (3).to_bytes(16, "big"), pin)


def setup(admin, *, legacy=False):
    settings = {
        "sunshine_name": "Astra Lab",
        "pairing_timeout_seconds": 75,
        "encoder": "software",
        "sw_preset": "ultrafast",
        "stream_audio": True,
    }
    code, res = admin.call("/api/config", settings, "PATCH")
    assert code == 200, (code, res)
    data = admin.get("/api/clients/list")["named_certs"][0]
    code, res = admin.call(
        "/api/clients/update",
        dict(
            uuid=data["uuid"],
            name="Astra Device",
            enabled=True,
            perm=7 << 24,
            **({"allow_sleep": False} if legacy else {}),
        ),
    )
    assert code == 200, (code, res)
    event(
        "saved",
        settings=settings,
        perm=admin.get("/api/clients/list")["named_certs"][0].get("perm"),
    )


def continuity(admin):
    conf = admin.get("/api/config")
    assert (
        conf["sunshine_name"] == "Astra Lab"
        and conf["pairing_timeout_seconds"] == 75
        and conf["encoder"] == "software"
    )
    assert (
        sum(
            d.get("name") == "Astra Device"
            for d in admin.get("/api/clients/list")["named_certs"]
        )
        == 1
    )


def announcement(output, label, changed):
    import re

    text = output.read_bytes().decode(errors="replace")
    address = r"(?:0\.0\.0\.0|127\.0\.0\.1)"
    line = re.search(
        r"Web console https://127\.0\.0\.1:48990/  \|  "
        rf"Moonlight HTTP {address}:48989 and HTTPS {address}:48984",
        text,
    )
    event("announcement", label=label, message=line[0] if line else None)
    if changed:
        assert line, (
            "the signed entry did not emit a complete console and Moonlight address"
        )


def composition(prefix, admin, game, label, component, changed):
    """Observe all three product surfaces after each isolated change."""
    import subprocess

    command = subprocess.run(
        [*prefix, "modules", "pairing-policy"],
        check=False,
        capture_output=True,
        timeout=35,
    )
    report = command.returncode == 0
    if report:
        assert json.loads(command.stdout) == {"version": 1, "pending": 2}
    else:
        assert b"invalid release command" in command.stderr, command.stderr[-320:]
    assert report == (changed and component == "host.entry")
    status, info = request(48984, "/serverinfo", game)
    assert status == 200 and info.findtext("PairStatus") == "1"
    assert info.findtext("VibeshinePairedSessionControl") == "1"
    field = "AmaterasuSessionControlVersion"
    version = info.findtext(field)
    assert version == ("1" if changed and component == "host.sessions" else None)
    _, guest = request(48989, "/serverinfo")
    assert guest.find(field) is None
    limit = 1 if changed and component == "host.enrollment" else 2
    pairing(admin, label, limit)
    event(
        "composition",
        label=label,
        policy_report=report,
        session_version=version,
        limit=limit,
    )


def titles(game, label):
    status, doc = request(48984, "/applist", game)
    names = [x.text for x in doc.findall(".//AppTitle")]
    event("titles", label=label, titles=names, xml=doc.get("status_code"))
    assert status == 200 and doc.get("status_code") == "200"
    return names


def stream(game, label, send_keys=False, *, receiver=None, proof=None):
    import re
    import subprocess
    import sys

    def run(*args, check=True, **kw):
        return subprocess.run(args, check=check, timeout=40, **kw)

    key = "81" * 16
    status, reply = request(
        48984,
        "/launch?appid=2147483506&mode=640x480x60&rikey="
        + key
        + "&rikeyid=7&localAudioPlayMode=0",
        game,
    )
    assert reply.findtext("gamesession") == "1", (status, ET.tostring(reply)[:600])
    out = Path.cwd() / (label + ".h264")
    proc = run(
        receiver or ("/client/keys-receiver" if send_keys else "/client/receiver"),
        reply.findtext("sessionUrl0"),
        "640x480x60",
        "81",
        "vibeshine-input",
        "sdr",
        "1",
        "2",
        out,
        capture_output=True,
        check=False,
    )
    trace = proc.stderr.decode(errors="replace")
    if proc.returncode:
        print(trace[-2000:], file=sys.stderr)
    assert proc.returncode == 0, proc.returncode
    if send_keys:
        assert "Astra sent VK_APPS down and up" in trace
    data = out.read_bytes()
    if proof and proof.is_dir():
        (proof / (label + ".h264")).write_bytes(data)
    probe = json.loads(
        run(
            "ffprobe",
            "-v",
            "error",
            "-show_frames",
            "-select_streams",
            "v:0",
            "-show_entries",
            "frame=key_frame,width,height,pkt_pos,pict_type",
            "-of",
            "json",
            out,
            capture_output=True,
        ).stdout
    )
    frames = probe["frames"]
    keys = [i for i, x in enumerate(frames) if x["key_frame"] == 1]
    assert all((f["width"], f["height"]) == (640, 480) for f in frames)
    pics = int(re.search(r"Moonlight received (\d+) video pictures", trace)[1])

    def decode(d):
        raw = run(
            "ffmpeg",
            "-v",
            "error",
            "-xerror",
            "-f",
            "h264",
            "-i",
            "pipe:0",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "pipe:1",
            input=d,
            capture_output=True,
        ).stdout
        assert len(raw) % (640 * 480 * 3) == 0 and max(raw) <= 3
        return len(raw) // (640 * 480 * 3)

    count = decode(data)
    assert pics == count == len(frames) and pics >= 40, (pics, count, len(frames))
    after_startup = [i for i in keys if i >= 10]
    late = (
        decode(data[int(frames[after_startup[0]]["pkt_pos"]) :]) if after_startup else 0
    )
    event(
        "stream",
        label=label,
        receiver=pics,
        decoded=count,
        key_frames=keys,
        midstream_decode=late,
        sha256=sha(data),
        bytes=len(data),
        pixels="all RGB <=3",
    )
    return keys


def extension_action(ctx):
    conn = (
        http.client.HTTPSConnection("127.0.0.1", 48984, context=ctx, timeout=6)
        if ctx
        else http.client.HTTPConnection("127.0.0.1", 48989, timeout=6)
    )
    try:
        conn.request("GET", "/astra/status")
        resp = conn.getresponse()
        return resp.status, resp.read()[:200].decode()
    finally:
        conn.close()


def inspect_extension(admin, game, label, expected=None):
    name = "host.astra.example"
    continuity(admin)
    answer = extension_action(game)
    info = request(48984, "/serverinfo", game)[1]
    caps = [f.attrib for f in info.findall(".//Feature") if f.get("provider") == name]
    settings = [
        m for m in admin.get("/api/plugins/settings")["plugins"] if m["id"] == name
    ]
    unpaired = extension_action(None)
    event(
        "extension",
        label=label,
        route=answer,
        caps=caps,
        settings=settings,
        unpaired=unpaired,
    )
    assert "astra-" not in unpaired[1]
    if expected is None:
        assert not settings and not caps and "astra-" not in answer[1]
        return
    assert answer == (200, "astra-" + expected)
    assert len(caps) == len(settings) == 1
    return settings[0]
