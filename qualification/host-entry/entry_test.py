"""Entry ABI integration. Run inside entry-test.sh, never against a live host.

The test supplies the v1 call directly. It does not certify shell activation.
"""

import ctypes
import json
import os
import shutil
import signal
import socket
import sqlite3
import ssl
import subprocess
import sys
import time
from contextlib import closing
from pathlib import Path

WIN = sys.platform == "win32"
ROOT = Path(__file__).resolve().parent
if not __debug__:
    raise RuntimeError("test requires assertions")
if WIN:
    if not ctypes.windll.shell32.IsUserAnAdmin():
        raise RuntimeError("requires an administrator")
    sys.path[:0] = [
        str(ROOT / "packaging/modules"),
        str(ROOT / "packaging/modules/tests"),
    ]
    import windows_native as native
    import windows_service as service
elif Path.cwd() != Path("/tmp") or not (
    Path("/input/libamaterasu_host.so").exists()
    or Path("/package/vibeshine-core").is_file()
):
    raise RuntimeError("use the isolated entry test")
else:
    sys.path[:0] = ["/producer", "/scripts", "/"]
    import entry_fixtures as fixtures
import release
import wire

FIELD = "pairing_max_pending"
PROJECT = "amaterasu.host"
TARGET = "x86_64-windows" if WIN else "x86_64-linux"
DIST = ROOT / "dist" if WIN else Path("/dist")
LINKED = ROOT / "vibeshine-core.exe" if WIN else Path("/linked")
POLICY = "host.pairing-policy"
BASE = Path("base")
NEXT = Path("next")
UPDATE = Path("update")
READY = Path("confirmed")
DB = Path("core.sqlite").resolve()


def call_entry(folder, reject=False):
    if WIN:
        # PE closure was checked on the producer. Verify the signed envelopes
        # in the private test selection before loading the DLL.
        trust = json.loads((folder / "root.json").read_bytes())
        assert release.digest(folder / "root.json") == sys.argv[2]
        manifest = release.verify(
            trust["releases"],
            "release",
            json.loads((folder / "release.json").read_bytes()),
        )
        assert manifest["project"] == PROJECT and manifest["platform"] == TARGET
        for item in manifest["modules"]:
            mod = json.loads(item["signed"])
            release.verify(
                trust["publishers"][mod["publisher"]]["quorum"], "artifact", item
            )
            assert (
                mod["platform"] == TARGET
                and mod["project"] == PROJECT
                and Path(mod["file"]).name == mod["file"]
            )
    else:
        release.verify_seed(folder, TARGET)
    manifest, signed = release.read_release(folder / "release.json")
    modules = {k: json.loads(item["signed"]) for k, item in signed.items()}
    directory = folder.resolve().with_suffix(".image")
    directory.mkdir(exist_ok=True)
    for module in modules.values():
        image = directory / module["file"]
        if not image.exists():
            (directory / module["file"]).hardlink_to(
                folder / "objects" / module["sha256"]
            )
        assert release.digest(image) == module["sha256"]
    if reject:
        modules[POLICY]["grants"] = ["native"]
    payload = json.dumps(
        dict(
            graph=dict(modules=modules, entry="host.entry", sequence=manifest["sequence"]),
            directory=str(directory),
            arguments=["serve", str(DB), "--init-port", "48989"]
            if WIN
            else ["serve", "--service", "/tmp"],
            trial=True,
        )
    ).encode()
    start = ctypes.CDLL(
        str(directory / modules["host.entry"]["file"])
    ).amaterasu_start_v1
    callback = ctypes.CFUNCTYPE(ctypes.c_bool)

    @callback
    def ready():
        READY.touch(exist_ok=False)
        return True

    start.argtypes = [ctypes.c_char_p, ctypes.c_size_t, callback]
    start.restype = ctypes.c_int
    return start(payload, len(payload), ready)


def prepare(installed=None):
    if WIN and not installed:
        for seed in (BASE, NEXT):
            shutil.copytree(ROOT / seed, seed)
    elif not installed:
        fixtures.prepare()
    for name in ["device"] + [f"astra-device{i}" for i in range(1, 5)]:
        if WIN:
            service.client(name)
            continue
        subprocess.run(
            [
                "openssl",
                "req",
                "-config",
                "/dev/null",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-x509",
                "-subj",
                "/CN=" + name,
                "-keyout",
                name + ".key",
                "-out",
                name + ".pem",
            ],
            check=True,
            stderr=subprocess.DEVNULL,
        )
    cert = ssl.PEM_cert_to_DER_cert(Path("device.pem").read_text())
    with closing(sqlite3.connect(DB)) as conn, conn:
        conn.execute("CREATE TABLE devices(cert BLOB PRIMARY KEY NOT NULL)")
        conn.execute("INSERT INTO devices VALUES (?)", (cert,))


def check(label, folder, limit, identity=None, installed=None, *, maximum=5):
    READY.unlink(missing_ok=True)
    cmd = (
        [
            sys.executable,
            "-I",
            "-B",
            __file__,
            str(folder),
            release.digest(folder / "root.json"),
        ]
        if folder and not installed
        else [LINKED, "serve", str(DB), "--init-port", "48989"]
    )
    if installed:
        cmd = [installed.host, "serve", str(DB), "--init-port", "48989"]
    log = Path(label + ".log")
    with log.open("wb") as out:
        p = subprocess.Popen(
            cmd,
            creationflags=subprocess.CREATE_NEW_PROCESS_GROUP
            if installed and WIN
            else 0,
            stdout=out,
            stderr=out,
            env=None if folder else dict(os.environ, STREAMING_WEB_DIR=str(DIST)),
        )
    try:
        ca = wire.wait_for_host(p, timeout=16)
        if installed:
            installed.audit(p, label)
        elif folder:
            for _ in range(150):
                if READY.exists() or p.poll() is not None:
                    break
                time.sleep(0.05)
            assert READY.exists()
            if not WIN:
                maps = Path(f"/proc/{p.pid}/maps").read_text().splitlines()
                paths = {
                    Path(row.split(None, 5)[5])
                    for row in maps
                    if len(row.split(None, 5)) == 6 and "x" in row.split()[1]
                }
                selected = folder.resolve().with_suffix(".image")
                expected = {f for f in selected.iterdir() if f.suffix == ".so"}
                assert expected <= paths, expected - paths
                print(f"{label} mapped {len(expected)} selected images", flush=True)
        ctx = ssl.create_default_context(cadata=ca)
        ctx.check_hostname = False
        admin = wire.Admin(("127.0.0.1", 48990), ctx)
        if WIN:
            machine.before_login(ca)
        admin.login()
        if WIN:
            machine.confirm(label)
        game = ssl.create_default_context(cadata=ca)
        game.check_hostname = False
        game.load_cert_chain("device.pem", "device.key")
        status, info = wire.request(48984, "/serverinfo", game)
        assert status == 200 and info.findtext("PairStatus") == "1"
        uid = info.findtext("uniqueid")
        assert uid and (not identity or identity == (ca, uid))
        if installed:
            wire.titles(game, label)
            installed.media(admin, game, label)
        if not identity:
            assert (
                admin.call("/api/config", {"sunshine_name": "Entry Lab"}, "PATCH")[0]
                == 200
            )
        config = admin.get("/api/config")
        assert config["sunshine_name"] == "Entry Lab"
        if folder:
            assert admin.request("/") == (DIST / "index.html").read_bytes()
        if folder == NEXT:
            assert config["moduleFields"][0]["key"] == FIELD and config[FIELD] == limit
            assert admin.call("/api/config", {FIELD: maximum + 1}, "PATCH")[0] == 400
        else:
            assert FIELD not in config
        wire.pairing(admin, label, limit)
        if label == "updated":
            if not WIN:
                assert admin.call("/api/config", {FIELD: 2}, "PATCH")[0] == 200
                result = json.loads(
                    subprocess.check_output(
                        ["node", "/scripts/browser.cjs", "updated"],
                        input=admin.cookie,
                        text=True,
                        timeout=25,
                    )
                )
                print(result, flush=True)
                assert (
                    not result["errors"]
                    and result["named"]
                    and result["before"] == "2"
                    and result["write"]["status"] == 200
                    and result["reload"] == "3"
                )
                wire.pairing(admin, "browser", 3)
            assert admin.call("/api/config", {FIELD: 1}, "PATCH")[0] == 200
            wire.pairing(admin, "setting", 1)
        return ca, uid
    except BaseException:
        print(log.read_text(errors="replace")[-1800:])
        raise
    finally:
        if p.poll() is None:
            if WIN and installed:
                subprocess.run(
                    ["taskkill", "/T", "/F", "/PID", str(p.pid)],
                    capture_output=True,
                    timeout=15,
                    check=True,
                )
            else:
                p.terminate()
        p.wait(10)
        if sys.exc_info()[0] is None and not (installed and WIN):
            assert p.returncode in ((0, 1) if WIN else (0, -signal.SIGTERM))


def main(installed=None):
    global machine, DB
    for port in (48984, 48989, 48990):
        with socket.socket() as probe:
            probe.bind(("127.0.0.1", port))
    DB = Path("core.sqlite").resolve()
    prepare(installed)
    if not installed:
        assert (
            subprocess.run(
                [
                    sys.executable,
                    "-I",
                    "-B",
                    __file__,
                    "base",
                    release.digest(BASE / "root.json"),
                    "bad",
                ]
            ).returncode
            == 1
        )
        assert not READY.exists()
    if WIN:
        machine = native.Trial(ROOT)
        machine.prepare(DB)
    else:
        broker = subprocess.Popen(["/broker", "protect-core", "0"])
    try:
        for _ in range(0 if WIN else 100):
            if Path("/run/vibeshine-protected/core.sock").exists():
                break
            time.sleep(0.02)
        identity = check("compatibility", None, 2)
        if installed:
            return installed.exercise(identity)
        for label, folder, limit in [
            ("baseline", BASE, 2),
            ("updated", NEXT, 3),
            ("rollback", BASE, 2),
            ("restored", NEXT, 1),
            ("linked", None, 2),
        ]:
            check(label, folder, limit, identity)
    finally:
        if WIN:
            machine.close()
        else:
            broker.terminate()
            broker.wait(10)


if __name__ == "__main__":
    if len(sys.argv) > 1:
        sys.exit(call_entry(Path(sys.argv[1]), len(sys.argv) > 3))
    if WIN:
        with native.private_install() as private:
            try:
                os.chdir(private)
                main()
            finally:
                os.chdir(ROOT)
    else:
        main()
