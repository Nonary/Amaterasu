"""Frozen installation functional qualification. Runs only inside isolated.sh's private filesystem and loopback network."""

import contextlib
import hashlib
import json
import os
import runpy
import sqlite3
import ssl
import subprocess
import sys
import threading
import time
from pathlib import Path

assert (
    Path(__file__) == Path("/scripts/trial.py") and os.environ["HOME"] == "/home/test"
)
os.umask(0o077)


def event(kind, **kw):
    print(json.dumps(dict(kind=kind, **kw), sort_keys=True), flush=True)


def run(*args, check=True, **kw):
    return subprocess.run(args, check=check, timeout=35, **kw)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def digest(path):
    return sha(Path(path).read_bytes())


def files(root):
    return {
        str(p.relative_to(root)): digest(p)
        for p in sorted(root.rglob("*"))
        if p.is_file()
    }


def diff(old, new):
    return {
        p: new.get(p) for p in sorted(set(old) | set(new)) if old.get(p) != new.get(p)
    }


def wait(p, fn, n=500):
    for _ in range(n):
        if p.poll() is not None:
            raise RuntimeError("early exit " + str(p.returncode))
        if fn():
            return
        time.sleep(0.02)
    raise TimeoutError("not ready")


def stop(p):
    if p.poll() is None:
        p.terminate()
        try:
            p.wait(timeout=12)
        except subprocess.TimeoutExpired:
            p.kill()
            p.wait(timeout=4)
            raise


wire = runpy.run_path("/scripts/wire.py")
Admin = wire["Admin"]
request = wire["request"]
pairing = wire["pairing"]
setup = wire["setup"]
continuity = wire["continuity"]


db = Path("/tmp/core.sqlite")
std = Path("/usr/local/libexec/vibeshine2")
mod = Path("/home/test/.local/libexec/vibeshine2/modular")
variant, scenario = sys.argv[1:]
assert variant in {"standard", "modular"}
base = std if variant == "standard" else mod
host = base / "vibeshine-core"
feeds = Path("/feeds")
stores = Path("/var/lib/amaterasu-generations")
if scenario == "account":
    assert os.geteuid() == 1000 and os.getegid() == 1000
    feeds = Path("/tmp/offers")
    stores = Path(os.environ["XDG_STATE_HOME"]) / "vibeshine2/generations"
field = "pairing_max_pending"
identity = None


def init():
    assert not Path("/dev/uinput").exists() and not Path("/dev/dri").exists()

    run(
        "openssl",
        "req",
        "-config",
        "/dev/null",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-x509",
        "-subj",
        "/CN=Astra Fixture",
        "-keyout",
        "device.key",
        "-out",
        "device.pem",
        stderr=subprocess.DEVNULL,
    )
    cert = ssl.PEM_cert_to_DER_cert(Path("device.pem").read_text())
    with contextlib.closing(sqlite3.connect(db)) as c:
        c.execute("CREATE TABLE devices(cert BLOB PRIMARY KEY NOT NULL)")
        c.execute("INSERT INTO devices VALUES (?)", (cert,))
        c.commit()
    event(
        "setup",
        client=sha(cert),
        device_simulation="no GPU or uinput device",
        pid_namespace=os.getpid(),
    )


def process_id(p):
    children = Path(f"/proc/{p.pid}/task/{p.pid}/children").read_text().split()
    return int(children[0]) if children else p.pid


def system_images(p, label):
    """Hash the executable mappings supplied by the distribution's OS."""
    result = {}
    for line in Path(f"/proc/{process_id(p)}/maps").read_text().splitlines():
        fields = line.split(None, 5)
        if len(fields) != 6 or "x" not in fields[1]:
            continue
        path = fields[5]
        if not path.startswith(("/usr/lib/", "/usr/lib64/", "/lib/", "/lib64/")):
            continue
        with Path(path).open("rb") as image:
            assert os.fstat(image.fileno()).st_ino == int(fields[4]), path
            result[path] = hashlib.file_digest(image, "sha256").hexdigest()
    assert result
    event("system-images", label=label, images=result)
    return result


def mappings(p):
    result = {}
    pid = process_id(p)
    for line in Path(f"/proc/{pid}/maps").read_text().splitlines():
        parts = line.split(None, 5)
        if len(parts) < 6 or "x" not in parts[1]:
            continue
        f = parts[5]
        if (
            f.startswith(
                (
                    "/tmp/",
                    "/var/lib/amaterasu-generations/",
                    str(base),
                    str(std),
                    "/proc/",
                )
            )
            and Path(f).is_file()
        ):
            assert Path(f).stat().st_ino == int(parts[4]), f
            result[f] = digest(f)
        elif "memfd:session" in f:
            result[f] = "sealed session image"
    return result


@contextlib.contextmanager
def serve(host, label, extra=None, *, legacy=False, enrolled=None):
    global identity
    log = Path("/tmp/service.log")
    with log.open("wb") as f:
        p = subprocess.Popen(
            [
                std / "vibeshine-launch",
                host,
                "serve",
                *([db, "--init-port", "48989"] if legacy else ["--service", db.parent]),
            ],
            env=dict(os.environ, **(extra or {})),
            stderr=f,
            stdout=f,
        )
        try:
            ca = wire["wait_for_host"](p, timeout=15)
            if not legacy:
                generation_status()  # wait for the trial handoff before sending requests
            ctx = ssl.create_default_context(cadata=ca)
            ctx.check_hostname = False
            admin = Admin(("127.0.0.1", 48990), ctx)
            admin.login()
            game = ssl.create_default_context(cadata=ca)
            game.check_hostname = False
            game.load_cert_chain("device.pem", "device.key")
            status, info = request(48984, "/serverinfo", game)
            assert (
                status == 200
                and info.findtext("PairStatus") == "1"
                and info.findtext("uniqueid")
            )
            cert_hash = sha(ssl.PEM_cert_to_DER_cert(ca))
            device = wire["original_device"](admin, label, enrolled)
            cur = (cert_hash, info.findtext("uniqueid"), device["uuid"])
            if identity is None:
                identity = cur
            assert identity == cur
            if not legacy:
                check_running(p, label)
            cfg = admin.get("/api/config")
            event(
                "started",
                label=label,
                host=str(host),
                exe=os.readlink(f"/proc/{p.pid}/exe"),
                maps=mappings(p),
                identity=cur,
                pair_status=1,
                admin_login=True,
                settings={
                    k: cfg.get(k)
                    for k in (
                        "revision",
                        "sunshine_name",
                        "pairing_timeout_seconds",
                        "encoder",
                        "pairing_max_pending",
                    )
                },
            )
            yield admin, game, p
        except BaseException:
            print(log.read_text()[-2800:], file=sys.stderr)
            raise
        finally:
            stop(p)
        if legacy:
            # Some linked hosts use the default SIGTERM disposition.
            import signal

            assert p.returncode in (0, -signal.SIGTERM), p.returncode
            event("legacy-exit", returncode=p.returncode)
        else:
            assert p.returncode == 0, p.returncode


titles = wire["titles"]


def stream(game, label, send_keys=False):
    return wire["stream"](game, label, send_keys, proof=Path("/proof"))


def command(*args, expected=None, feed=None, program=host):
    env = dict(os.environ)
    if feed:
        env["AMATERASU_RELEASE_FEED"] = str(feeds / feed)
    result = run(program, *args, env=env, text=True, capture_output=True, check=False)
    if expected:
        assert result.returncode != 0 and expected in result.stderr, (
            args,
            result.stderr[-500:],
        )
        event(
            "rejection", args=list(map(str, args)), reason=result.stderr.strip()[-320:]
        )
        return
    if result.returncode:
        raise AssertionError((args, result.stderr[-1000:]))
    return result.stdout


def cli(*args, **options):
    output = command(*args, **options)
    if output is not None:
        return json.loads(output)


def generation_status():
    return cli("generation", "status")


def check_running(p, label):
    selected = generation_status()["active"]
    selected_modules = selected["modules"]
    listed = command("modules", "list").splitlines()
    entries = {
        k: (int(version), digest)
        for k, _, _, version, digest in (x.split("\t") for x in listed)
    }
    assert entries == {
        k: (m["version"], m["sha256"]) for k, m in selected_modules.items()
    }
    actual = {
        Path(path).name: sha
        for path, sha in mappings(p).items()
        if "memfd:" not in path
    }
    expected = {
        m["file"]: m["sha256"]
        for m in selected_modules.values()
        if m["kind"] in ("entry", "library")
        and "session-extension" not in m["grants"]
        and (
            m["file"] in actual
            or not any(export["name"] == "pyrowave" for export in m["provides"])
        )
    }
    expected[host.name] = digest(host)
    assert actual == expected, diff(expected, actual)
    event(
        "mapped",
        label=label,
        graph=selected["id"],
        sequence=selected["sequence"],
        images=actual,
    )
    return actual


def signature(stage, module, seq):
    initial = generation_status()["active"]
    package = feeds / stage
    meta = json.loads(json.loads((package / "release.json").read_bytes())["signed"])
    members = {
        m["id"]: m for m in (json.loads(record["signed"]) for record in meta["modules"])
    }
    changes = {
        k
        for k, v in members.items()
        if initial["modules"].get(k, {}).get("sha256") != v["sha256"]
    }
    actual = {x.name for x in (package / "objects").glob("*")}
    assert actual == {members[k]["sha256"] for k in changes}, (stage, changes, actual)
    args = [module] if isinstance(module, str) else []
    cli("modules", "update", *args, feed=stage)
    state = generation_status()
    assert state["active"] == initial
    candidate = state["pending"]
    assert candidate["sequence"] == seq
    changed = diff(initial["modules"], candidate["modules"])
    assert set(changed) == (set(module) if isinstance(module, list) else {module}), (
        list(changed)
    )
    event(
        "stage",
        name=stage,
        sequence=seq,
        changed=sorted(changed),
        objects=sorted(actual),
        bytes=sum(x.stat().st_size for x in (package / "objects").glob("*")),
        active=initial["id"],
        pending=candidate["id"],
    )
    return candidate


def rollback(previous, only=None):
    args = [only] if only else []
    cli("modules", "rollback", *args)
    assert generation_status()["active"] == previous
    event("rollback", sequence=previous["sequence"])


def devices():
    controls = []
    count = 4
    if scenario == "candidate":
        plan = json.loads((feeds / "candidate.json").read_bytes())
        count = max(count, plan.get("pairing_limit", 0) + 1)
    for i in range(1, count + 1):
        run(
            "openssl",
            "req",
            "-config",
            "/dev/null",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-x509",
            "-subj",
            f"/CN=Astra test device {i}",
            "-keyout",
            f"astra-device{i}.key",
            "-out",
            f"astra-device{i}.pem",
            stderr=subprocess.DEVNULL,
        )
        controls.append(
            sha(ssl.PEM_cert_to_DER_cert(Path(f"astra-device{i}.pem").read_text()))
        )
    assert len(set(controls)) == count
    event("clients", distinct_leaf_hashes=controls)


def browser(admin, label, visible):
    report = json.loads(
        run(
            "node",
            "/scripts/browser.cjs",
            label,
            input=admin.cookie,
            text=True,
            stdout=subprocess.PIPE,
        ).stdout
    )
    recorded = admin.get("/api/config").get(field)
    event("console", backend=recorded, **report)
    assert not report["errors"] and report["field"] == visible
    if visible:
        assert report["named"] and report["write"]["status"] == 200 and recorded == 3
        assert report["before"] == "1" and report["reload"] == "3"
    else:
        assert report["timeout_visible"] and recorded is None
    return report


def retries(admin):
    assert admin.call("/api/config", {"pairing_timeout_seconds": 15}, "PATCH")[0] == 200
    results = []

    def begin():
        cert = Path("astra-device1.pem").read_bytes().hex()
        wire = request(
            48989,
            f"/pair?uniqueid=repeat&phrase=getservercert&salt={'12' * 16}&clientcert={cert}",
        )[1]
        results.append(wire.get("status_code"))

    def pending():
        return admin.get("/api/pairing/pending")["requests"]

    def fresh(old=None):
        thread = threading.Thread(target=begin, daemon=True)
        thread.start()
        for _ in range(100):
            items = pending()
            if len(items) == 1 and items[0]["ticket"] != old:
                return thread, items[0]["ticket"]
            time.sleep(0.03)
        raise AssertionError("waiting ticket did not change")

    first, stale = fresh()
    second, live = fresh(stale)
    first.join(3)
    assert results == ["409"]

    def approve(ticket):
        return admin.call(
            "/api/pin", {"ticket": ticket, "pin": "2451", "name": "Retry"}
        )[0]

    assert approve(stale) != 200 and len(pending()) == 1
    assert request(48989, "/serverinfo")[1].get("status_code") == "200"
    second.join(20)
    assert results == ["409", "409"] and pending() == [] and approve(live) != 200
    assert admin.call("/api/config", {"pairing_timeout_seconds": 75}, "PATCH")[0] == 200
    event("expiry", superseded=True, stale_approval=False, replies=results)


def candidate_case(original):
    plan = json.loads((feeds / "candidate.json").read_bytes())
    path = feeds / "candidate/release.json"
    sequence = json.loads(json.loads(path.read_bytes())["signed"])["sequence"]
    for label in ("baseline", "candidate", "rollback"):
        expected = original
        if label == "candidate":
            expected = signature("candidate", plan["changed"], sequence)
        elif label == "rollback":
            rollback(original)
        with serve(host, label) as (admin, game, _):
            state = generation_status()
            assert state["active"] == expected and state["pending"] is None
            if label == "baseline":
                setup(admin)
            continuity(admin)
            titles(game, label)
            if "pairing_limit" in plan:
                pairing(
                    admin, label, plan["pairing_limit"] if label == "candidate" else 2
                )
            event(
                "release-trial", label=label, graph=expected["id"], offer=digest(path)
            )


def policy_case(original, in_browser=False):
    enrolled = None
    key = "host.pairing-policy"
    for tag, limit in [("baseline", 2), ("upgrade", 3), ("rollback", 2)]:
        if tag == "upgrade":
            report = cli("modules", "check", key, feed="three")
            assert any(m["id"] == key and m["available"] for m in report["modules"])
            candidate = signature("three", key, 3)
            cli("modules", "check", key, feed="three")
        if tag == "rollback":
            rollback(original, key)
        with serve(host, tag, enrolled=enrolled) as (admin, _, p):
            if tag == "baseline" and scenario != "adoption":
                setup(admin)
            continuity(admin)
            if tag == "baseline":
                initial_maps = check_running(p, tag)
                os_images = system_images(p, tag)
            else:
                assert check_running(p, tag) == initial_maps
                current = system_images(p, tag)
                assert current == os_images, diff(os_images, current)
            assert admin.get("/api/config").get(field) == (3 if limit == 3 else None)
            if tag == "upgrade":
                enrolled = pairing(admin, tag, limit, enroll_third=True)
            else:
                pairing(admin, tag, limit)
            state = generation_status()
            assert state["pending"] is None
            assert state["active"] == (candidate if tag == "upgrade" else original)
            if tag == "upgrade":
                cli("modules", "update", key, feed="three")
                assert generation_status() == state
                assert admin.call("/api/config", {field: 4}, "PATCH")[0] == 400
                assert admin.call("/api/config", {field: 1}, "PATCH")[0] == 200
                pairing(admin, "limited", 1)
                if in_browser:
                    browser(admin, tag, True)
                else:
                    assert admin.call("/api/config", {field: 3}, "PATCH")[0] == 200
                    retries(admin)
            else:
                assert admin.call("/api/config", {field: 3}, "PATCH")[0] == 400
                if in_browser:
                    browser(admin, tag, False)
            assert len(admin.get("/api/clients/list")["named_certs"]) == (
                2 if enrolled else 1
            )
        assert files(std) == immutable
    event("policy", result="passed", limits=[2, 3, 1, 2], browser=in_browser)
    return enrolled


def updates_case(original):
    import shutil

    key = "host.pairing-policy"
    plan = Path("/tmp/channel")
    for name, channel in (("three", "stable"), ("again", "canary")):
        shutil.copytree(feeds / name, plan / channel)
    env = {"AMATERASU_RELEASE_FEED": str(plan / "{channel}")}

    def report(label, **action):
        if action:
            code, res = admin.call(admin.route, action)
            assert code in (200, 202) and res["busy"], (code, res)
        for _ in range(250):
            status = admin.get(admin.route)
            if not status["busy"] and status["report"]:
                assert not status["error"], status["error"]
                current = status["report"]
                assert current["selection"] == "signed" and "/tmp" not in json.dumps(
                    current
                )
                (row,) = (r for r in current["modules"] if r["id"] == key)
                assert row["bundled"] is None
                event(
                    "updater",
                    label=label,
                    policy=row,
                    mode=current["mode"],
                    channel=current["channel"],
                    running=current["running_sequence"],
                    pending=current["pending_sequence"],
                )
                return current, row
            time.sleep(0.03)
        raise TimeoutError("failed to retrieve signed update report")

    def actions(tag, commands):
        observed = json.loads(
            run(
                "node",
                "/scripts/browser.cjs",
                tag,
                input=admin.cookie,
                text=True,
                stdout=subprocess.PIPE,
            ).stdout
        )
        event("console-actions", **observed)
        assert not observed["errors"]
        assert key in observed["line"]
        assert ("Running 1" if tag == "stage" else "Running 3") in observed["line"]
        assert [(r["action"], r["id"]) for r in observed["changes"]] == [
            (c, key) for c in commands
        ]
        assert all(x["status"] in (200, 202) for x in observed["changes"])

    with serve(host, "updater-baseline", env) as (admin, _, _):
        setup(admin)
        current, row = report("initial")
        assert current["mode"] == "off" and current["channel"] == "stable"
        assert row["configured"] and row["running"] == 1 and not row["changed"]
        for payload in (
            {"action": "check", "id": None},
            {"action": "update", "id": "host.missing"},
            {"action": "rollback", "id": key},
        ):
            code, res = admin.call(admin.route, payload)
            assert code == 400, (payload, code, res)
        assert (
            report("change-channel", action="channel", channel="canary")[0]["channel"]
            == "canary"
        )
        assert (
            report("reset-channel", action="channel", channel="stable")[0]["channel"]
            == "stable"
        )
        actions("stage", ["check", "update"])
        current, row = report("staged")
        assert (
            current["pending_sequence"] == 3
            and row["running"] == 1
            and row["selected"] == "3"
        )
        assert row["changed"] and row["can_rollback"] and not row["available"]
        staged = generation_status()
        assert staged["active"] == original and set(
            diff(original["modules"], staged["pending"]["modules"])
        ) == {key}
        pairing(admin, "updater-running", 2)
    with serve(host, "updater-applied") as (admin, _, _):
        continuity(admin)
        current, row = report("offline")
        assert current["channel"] is None and current["running_sequence"] == 3
        assert (
            row["running"] == 3
            and not row["configured"]
            and row["can_rollback"]
            and not row["changed"]
        )
        pairing(admin, "updater-applied", 3)
        actions("revert", ["rollback"])
        current, row = report("reverted")
        assert row["running"] == 3 and row["selected"] == "1" and row["changed"]
        assert generation_status()["active"] == original
    with serve(host, "updater-restored", env) as (admin, _, _):
        continuity(admin)
        pairing(admin, "updater-restored", 2)
        current, row = report("restored")
        assert row["running"] == 1 and not row["changed"]
        report("canary", action="channel", channel="canary")
        assert (
            report("automatic", action="policy", mode="install")[0]["mode"] == "install"
        )
    # A scheduled attempt should stage a newer release once, without changing running code.
    tick = cli("modules", "updater", "tick", feed=env["AMATERASU_RELEASE_FEED"])
    assert (
        tick["pending_sequence"] == 5
        and tick["running_sequence"] == original["sequence"]
    )
    assert tick["next_check"] - tick["last_check"] == 14400
    assert cli("modules", "updater", "tick", feed=env["AMATERASU_RELEASE_FEED"]) == tick
    rollback(original, key)
    cli("modules", "updater", "policy", "off")
    event(
        "automatic",
        channel="canary",
        seconds=14400,
        sequence=tick["pending_sequence"],
        cancelled=True,
    )


def store_dir():
    (folder,) = stores.glob("*/vibeshine-core")
    return folder


def rejected(original):
    for name, reason in {
        "unsigned": "missing or excessive signatures",
        "other": "release signature threshold",
        "wrong-project": "release signature threshold",
        "wrong-role": "artifact signature threshold",
        "altered": "digest mismatch",
        "incompatible": "incompatible interface",
        "missing": "missing provider",
        "no-encoder": "missing provider",
        "conflict": "conflicting selection",
        "ungranted": "publisher, platform or privilege mismatch",
    }.items():
        cli("generation", "stage", feeds / name, expected=reason)
        result = generation_status()
        assert result["active"] == original and result["pending"] is None
        assert result["sequence_floor"] == original["sequence"]
    cli(
        "generation",
        "stage",
        feeds / "three",
        "host.encode",
        expected="change other modules",
    )
    cli(
        "generation",
        "rotate",
        feeds / "forbidden-rotation",
        expected="root signature threshold",
    )
    cli(
        "generation",
        "stage",
        feeds / "three",
        expected="release signature threshold",
        program=std / "vibeshine-module-state",
    )


def interrupt_stage():
    folder = store_dir()
    before = generation_status()
    child = subprocess.Popen(
        [host, "generation", "stage", feeds / "interrupt"], stdout=subprocess.DEVNULL
    )
    size = 0
    try:
        for _ in range(20000):
            if child.poll() is not None:
                raise AssertionError("missed the staging window")
            for path in folder.glob(".stage-*/console.bin"):
                if path.exists() and path.stat().st_size > 0:
                    size = path.stat().st_size
                    break
            if size:
                break
            time.sleep(0.0002)
        assert size
        child.kill()
        assert child.wait(timeout=5) == -9
    finally:
        stop(child)
    assert list(folder.glob(".stage-*"))
    assert generation_status() == before and not list(folder.glob(".stage-*"))
    event("interrupted_stage", bytes_before_kill=size, unchanged=True)


def interrupted_first_start(original):
    signature("three", "host.pairing-policy", 3)
    record = store_dir() / "selection.json"
    parent = subprocess.Popen(
        [std / "vibeshine-launch", host, "serve", "--service", db.parent],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:

        def starting():
            return (
                json.loads(record.read_bytes())["trial"]
                and Path(f"/proc/{parent.pid}/task/{parent.pid}/children")
                .read_text()
                .strip()
            )

        wait(parent, starting)
        trial = int(starting().split()[0])
        parent.kill()
        assert parent.wait(timeout=5) == -9
        result = generation_status()
        assert (
            result["failed"] == 3
            and result["active"] == original
            and result["pending"] is None
        )
        process = Path(f"/proc/{trial}/stat")
        for _ in range(80):
            if not process.exists() or process.read_text().split()[2] == "Z":
                break
            time.sleep(0.02)
        else:
            raise AssertionError("orphaned trial")
        event("interrupted_supervisor", failed=3, active=result["active"]["sequence"])
    finally:
        stop(parent)


def recovery_case(original):
    with serve(host, "before-fault") as (admin, _, _):
        setup(admin)
    rejected(original)
    interrupt_stage()
    interrupted_first_start(original)
    cli("generation", "stage", feeds / "three", expected="stale release sequence")
    signature("bad-start", "host.pairing-policy", 4)
    with serve(host, "auto-recovery") as (admin, _, _):
        continuity(admin)
        pairing(admin, "auto-recovery", 2)
        result = generation_status()
        assert (
            result["failed"] == 4
            and result["active"] == original
            and not result["pending"]
        )
        log = Path("/tmp/service.log").read_text()
        assert "Trial failed" in log and "invalid capacity" in log
        event(
            "failed_start",
            recovered=result["active"]["sequence"],
            failed=result["failed"],
        )
    candidate = signature("again", "host.pairing-policy", 5)
    with serve(host, "before-damage") as (admin, _, _):
        continuity(admin)
        assert generation_status()["active"] == candidate
        pairing(admin, "before-damage", 3)
    # Also damage a file shared by an active generation and its parent.
    # The signed seed is an independent source for this exact object.
    shared = candidate["modules"]["host.config"]
    shared_path = store_dir() / candidate["id"] / shared["file"]
    assert shared_path.stat().st_nlink >= 2
    shared_path.write_bytes(b"incomplete")
    with serve(host, "damaged-shared") as (admin, _, _):
        continuity(admin)
        assert "Restored selected bytes" in Path("/tmp/service.log").read_text()
        assert generation_status()["active"] == candidate
        assert digest(shared_path) == shared["sha256"]
        event("shared_repair", digest=digest(shared_path))
    # Damage only the new, non-shared payload in the private test image.
    module = candidate["modules"]["host.pairing-policy"]
    victim = store_dir() / candidate["id"] / module["file"]
    victim.write_bytes(b"incomplete")
    with serve(host, "damaged-current") as (admin, _, _):
        continuity(admin)
        assert generation_status()["active"] == original
        assert "failed verification" in Path("/tmp/service.log").read_text()
        pairing(admin, "damaged-current", 2)
    cli("modules", "rotate", feeds / "rotation")
    result = generation_status()
    assert (
        result["root"] == 2
        and result["active"] == original
        and result["sequence_floor"] == 5
    )
    cli(
        "generation", "stage", feeds / "retired", expected="release signature threshold"
    )
    candidate = signature("after-rotation", "host.pairing-policy", 6)
    with serve(host, "new-root") as (admin, _, _):
        continuity(admin)
        pairing(admin, "new-root", 3)
        assert generation_status()["active"] == candidate
    rollback(original, "host.pairing-policy")
    with serve(host, "re-endorsed-base") as (admin, _, _p):
        continuity(admin)
        pairing(admin, "re-endorsed-base", 2)
        assert generation_status()["root"] == 2
    event("rotation", root=2, authorized_recovery=True)


def warnings():
    data = b"\n".join(
        f.read_bytes() for f in db.with_suffix(".sqlite.logs").rglob("*") if f.is_file()
    )
    return [
        data.count(s)
        for s in (
            b"Unsupported Moonlight input skipped",
            b"A paired input action is restricted",
        )
    ]


def independent_changes(original, scenario):
    first_sequence, names = {
        "startup": (85, ("host.entry",)),
        "composition": (80, ("host.entry", "host.sessions", "host.enrollment")),
        "media": (
            10,
            (
                "host.encode",
                "host.input",
                "host.remote-sessions",
                "host.release-client",
            ),
        ),
    }[scenario]
    for seq, name in enumerate(names, first_sequence):
        for phase in ("before", "changed", "rollback"):
            active = phase == "changed"
            label = name + "-" + phase
            if active:
                candidate = signature(
                    "startup" if scenario == "startup" else name, name, seq
                )
            elif phase == "rollback":
                rollback(original, name)
            logs = db.with_suffix(".sqlite.logs")
            if logs.is_dir():
                logs.rename(logs.with_name(label + "-prior-logs"))
            prior = warnings()
            with serve(host, label) as (admin, game, p):
                if label == names[0] + "-before":
                    setup(admin)
                continuity(admin)
                assert generation_status()["active"] == (
                    candidate if active else original
                )
                if scenario == "startup":
                    wire["announcement"](Path("/tmp/service.log"), label, active)
                    pairing(admin, label, 2)
                elif scenario == "composition":
                    wire["composition"]([host], admin, game, label, name, active)
                elif name == "host.encode":
                    points = stream(game, label)
                    assert any(i >= 10 for i in points) == active, points
                    if active:
                        pairing(admin, label, 2)
                elif name == "host.input":
                    stream(game, label, True)
                    selected = store_dir() / generation_status()["active"]["id"]
                    output = run(
                        "/client/input-probe",
                        capture_output=True,
                        env=dict(os.environ, LD_LIBRARY_PATH=str(selected)),
                        text=True,
                    ).stdout
                    assert "41 true 4 30" in output
                    assert ("5d true 101 127" in output) == active
                    assert ("5d false 101 127" in output) == active
                    event("input", label=label, probe=output.splitlines())
                elif name == "host.remote-sessions":
                    names = titles(game, label)
                    assert ("Remote Keyboard and Mouse" in names) == active
                    assert ("Remote Input" in names) != active
                else:
                    report = cli("modules", "updater", "status")
                    assert report["client_revision"] == (2 if active else 1)
                    observed = report.get("active_bytes")
                    assert observed == (
                        sum(m["size"] for m in candidate["modules"].values())
                        if active
                        else None
                    )
                    event(
                        "updater",
                        label=label,
                        revision=report["client_revision"],
                        size=observed,
                    )
                # Repeat after first use, including libraries opened lazily.
                project = check_running(p, label + "-used")
                external = system_images(p, label + "-used")
                if phase == "before":
                    baseline = project
                    os_images = external
                else:
                    expected_file = original["modules"][name]["file"]
                    assert set(diff(baseline, project)) == (
                        {expected_file} if active else set()
                    )
                    assert external == os_images, diff(os_images, external)
            if name == "host.input":
                unsupported, restricted = (j - i for i, j in zip(prior, warnings()))
                event(
                    "wire_key",
                    label=label,
                    unsupported=unsupported,
                    restricted=restricted,
                )
                assert (unsupported > 0) != active
                if active:
                    assert restricted > 0


def interfaces_case(original):
    with serve(host, "v1") as (admin, _, _):
        setup(admin)
    for folder, reason in [
        ("bad-major", "incompatible interface"),
        ("old-major", "incompatible interface"),
        ("destructive", "state is not reversible"),
        ("bad-link", "incompatible native linkage"),
    ]:
        cli("generation", "stage", feeds / folder, expected=reason)
        assert generation_status()["active"] == original
    signature("three", "host.pairing-policy", 3)
    with serve(host, "v1-reader-v1-new-data") as (admin, _, _):
        continuity(admin)
        pairing(admin, "v1-reader-v1-new-data", 3)
    rollback(original)
    signature("reader", "host.config", 21)
    with serve(host, "new-reader-v1-data") as (admin, _, _):
        continuity(admin)
        pairing(admin, "new-reader-v1-data", 2)
    rollback(original)
    cli(
        "generation",
        "stage",
        feeds / "new-major",
        "host.config",
        expected="change other modules",
    )
    signature("new-major", ["host.config", "host.pairing-policy"], 22)
    with serve(host, "v2-both") as (admin, _, _):
        continuity(admin)
        pairing(admin, "v2-both", 3)
        cli("generation", "rollback", "host.config", expected="change other modules")
    rollback(original)
    with serve(host, "v1-restored") as (admin, _, _):
        continuity(admin)
        pairing(admin, "v1-restored", 2)


def provider_case(original):
    name = "host.astra.example"
    assert name not in command("modules", "list")
    for path in [host, *(base / "signed/vibeshine-core/objects").iterdir()]:
        assert name.encode() not in path.read_bytes()

    def inspect(admin, game, p, label, expected=None):
        settings = wire["inspect_extension"](admin, game, label, expected)
        if expected:
            assert any("memfd:session" in x for x in mappings(p))
        return settings

    with serve(host, "before-add") as (admin, game, p):
        setup(admin)
        inspect(admin, game, p, "before")
    added = signature("provider", name, 30)
    with serve(host, "added") as (admin, game, p):
        assert generation_status()["active"] == added
        form = inspect(admin, game, p, "added", "1")
        path = "/api/plugins/settings/" + name
        for choice, code in [(4, 400), (3, 200)]:
            assert (
                admin.call(
                    path,
                    {"revision": form["revision"], "values": {"level": choice}},
                    "PUT",
                )[0]
                == code
            )
        assert wire["extension_action"](game) == (200, "astra-3")
        assert name in command("modules", "list")
    removed = signature("removal", name, 31)
    with serve(host, "removed") as (admin, game, p):
        assert generation_status()["active"] == removed
        inspect(admin, game, p, "removed")
        assert name not in command("modules", "list")
    command(
        "generation",
        "stage",
        feeds / "lost-state",
        name,
        expected="cannot read retained state",
    )
    assert generation_status()["active"] == removed
    rollback(added, name)
    with serve(host, "restored") as (admin, game, p):
        inspect(admin, game, p, "restored", "3")


def assets_case(original):
    with serve(host, "before-ui") as (admin, _, _):
        setup(admin)
        assert browser(admin, "before-ui", False)["notice"] is None
    changed = signature("ui", "host.ui", 7)
    with serve(host, "changed-ui") as (admin, _, _):
        continuity(admin)
        assert generation_status()["active"] == changed
        assert browser(admin, "changed-ui", False)["notice"] == "Signed console update"
    rollback(original, "host.ui")
    with serve(host, "restored-ui") as (admin, _, _):
        continuity(admin)
        assert browser(admin, "restored-ui", False)["notice"] is None
    signature("bad-ui", "host.ui", 8)
    with serve(host, "bad-ui") as (admin, _, _):
        continuity(admin)
        state = generation_status()
        assert state["failed"] == 8 and state["active"] == original
        assert browser(admin, "bad-ui", False)["notice"] is None


def first_install():
    import shutil

    # Same unchanged executable and root.json. Only the root history,
    # endorsements and authorized policy differ in this *fresh* seed.
    path = Path("/tmp/fresh")
    seed = path / "signed" / host.name
    shutil.copytree(feeds / "fresh", seed)
    installer = path / host.name
    shutil.copy2(host, installer)
    assert digest(installer) == digest(host)
    assert digest(seed / "root.json") == digest(
        base / "signed" / host.name / "root.json"
    )
    chain = seed / "roots.json"
    valid = chain.read_bytes()
    chain.write_text(
        json.dumps([json.loads((feeds / "forbidden-rotation/root.json").read_bytes())])
    )
    command(
        "generation", "status", program=installer, expected="root signature threshold"
    )
    assert not list(stores.glob("*/vibeshine-core/selection.json"))
    chain.write_bytes(valid)
    status = cli("generation", "status", program=installer)
    assert status["root"] == 2 and status["active"]["sequence"] == 6
    assert generation_status() == status
    event(
        "fresh",
        root=status["root"],
        shell=digest(installer),
        original_pin=digest(seed / "root.json"),
        history=digest(chain),
        selection=status["active"]["id"],
    )


def operator_case(original):
    import shutil

    from cryptography.exceptions import InvalidSignature

    sys.path.insert(0, "/")
    import session_plugin

    # The whole install stays mounted read-only. Operator receipts are
    # installed in a private copy under a fresh installation directory.
    directory = Path("/tmp/operator")
    test_host = directory / host.name
    directory.mkdir()
    shutil.copy2(host, test_host)
    shutil.copytree(base / "signed" / host.name, directory / "signed" / host.name)
    frozen = files(directory)

    def check(*expected):
        result = command("session-plugins", "check", program=test_host).splitlines()
        assert result == list(expected), result

    def install(publisher):
        session_plugin.install(
            test_host, feeds / "operator.zip", publisher, Path("/operator.json")
        )

    check()
    publisher = (feeds / "operator.pub").read_text().strip()
    try:
        install("00" * 32)
    except InvalidSignature:
        pass
    else:
        raise AssertionError("untrusted publisher was accepted")
    assert files(directory) == frozen
    install(publisher)
    check("multiuser")
    receipt = directory / "session-plugins/multiuser.json"
    helper = directory / "docs/probe.txt"
    event(
        "operator",
        receipt=digest(receipt),
        abi=command("session-plugins", "abi", program=test_host).strip(),
    )
    saved = helper.read_bytes()
    helper.write_bytes(b"changed")
    command(
        "session-plugins", "check", program=test_host, expected="helper digest mismatch"
    )
    helper.write_bytes(saved)
    check("multiuser")
    command(
        "linux-seat-check",
        "unknown",
        program=test_host,
        expected="Invalid private desktop command",
    )
    session_plugin.remove(test_host, "multiuser")
    check()
    assert files(directory) == frozen and generation_status()["active"] == original
    event("operator_removed", files=len(frozen), generation=original["id"])


def desktop_case():
    import socket

    service = std / "amaterasu-desktop"
    seat = std / "amaterasu-seat-display"
    pair = socket.socketpair()
    with pair[0] as peer, pair[1]:
        denied = run(seat, stdin=peer, capture_output=True, check=False)
        assert denied.returncode and b"needs a non-root peer" in denied.stderr
    command(
        "generation",
        "stage",
        feeds / "desktop",
        program=seat,
        expected="release signature threshold",
    )

    def selected(*args):
        return cli("generation", *args, program=service)

    original = selected("status")["active"]
    with socket.socket(socket.AF_UNIX) as listener:
        source = Path("/tmp/wayland-2")
        listener.bind(str(source))

        def publish(label, diagnostics):
            run_dir = Path("/tmp") / label
            run_dir.mkdir(mode=0o700)
            p = subprocess.Popen(
                [service],
                env=dict(
                    os.environ,
                    XDG_RUNTIME_DIR="/tmp",
                    WAYLAND_DISPLAY="wayland-2",
                    RUNTIME_DIRECTORY=str(run_dir),
                ),
            )
            try:
                wait(p, (run_dir / "current").exists)
                active = selected("status")["active"]
                assert (run_dir / "current").samefile(source)
                marker = run_dir / "generation"
                assert marker.exists() == diagnostics
                if diagnostics:
                    assert marker.read_text() == os.readlink(run_dir / "current")
                event(
                    "desktop",
                    label=label,
                    diagnostics=diagnostics,
                    real_socket=True,
                    sequence=active["sequence"],
                    program=active["modules"]["desktop.program"]["sha256"],
                )
                return active
            finally:
                stop(p)

        assert publish("socket-before", False) == original
        next_graph = selected("stage", feeds / "desktop", "desktop.program")["pending"]
        assert diff(original["modules"], next_graph["modules"]).keys() == {
            "desktop.program"
        }
        assert publish("socket-updated", True) == next_graph
        assert selected("rollback", "desktop.program")["active"] == original
        assert publish("socket-restored", False) == original
        selected("stage", feeds / "no-interpreter", "desktop.program")
        command(program=service, expected="no authorized service program")
        state = selected("status")
        assert state["active"] == original and state["failed"] == 3
    event(
        "service_scope", unauthorized_peer="denied", missing_interpreter_grant="denied"
    )


def attached_case():
    service = std / "vibeshine-virtual-screen-capture"

    def selection(*args):
        return cli("generation", *args, program=service)

    expected = selection("status")["active"]
    unusable = run(service, capture_output=True, check=False)
    assert unusable.returncode != 0 and b"capture broker" in unusable.stderr
    event("capture", verified=expected["id"], unauthenticated_socket="denied")
    for seq in [2, 3, 4]:
        staged = selection("stage", feeds / f"attached-{seq}", "capture.entry")
        assert staged["pending"]["sequence"] == seq and staged["active"] == expected
        p = subprocess.Popen(
            [service], stderr=subprocess.PIPE, stdout=subprocess.PIPE, text=True
        )
        try:
            import select

            assert select.select([p.stdout], [], [], 12)[0]
            line = p.stdout.readline()
            assert line.startswith(f"pid={p.pid} "), line
            if seq == 3:
                p.kill()
            rc = p.wait(timeout=5)
            assert rc == {2: 1, 3: -9, 4: 0}[seq], (rc, p.stderr.read())
        finally:
            stop(p)
        result = selection("status")
        assert result["pending"] is None
        if seq == 4:
            assert result["active"] == staged["pending"]
            assert selection("rollback", "capture.entry")["active"] == expected
        else:
            assert result["active"] == expected and result["failed"] == seq
        event(
            "attached",
            seq=seq,
            pid=p.pid,
            exit=rc,
            selected=result["active"]["sequence"],
        )
    assert selection("status")["active"] == expected


def proton_case(original, enrolled):
    tool = Path("/tmp/simulated-proton")
    tool.mkdir()
    for name in ("user_settings.sample.py", "proton"):
        (tool / name).write_text("# fixture\n")
    settings = tool / "user_settings.py"
    settings.write_text("user_value = 42\n")
    settings.chmod(0o640)
    helper = tool / "_vibeshine_frame_limiter_v1.py"
    hashes = []
    for tag, changed in [("seed", False), ("changed", True), ("restored", False)]:
        if tag == "changed":
            signature("host.frame-limiter", "host.frame-limiter", 14)
            with serve(host, "proton-activation", enrolled=enrolled) as (admin, _, _):
                continuity(admin)
        if tag == "restored":
            rollback(original, "host.frame-limiter")
        command("proton", "install", tool)
        command("proton", "install", tool)
        assert settings.stat().st_mode & 0o777 == 0o640
        assert settings.read_text().count("BEGIN Vibeshine") == 1
        assert runpy.run_path(str(settings))["user_value"] == 42
        config = runpy.run_path(str(helper))["_edits"](
            {
                "provider": "mangohud",
                "limit_millihz": 116000,
                "method": "late",
                "preset": "custom",
                "graph": True,
            },
            {},
        )
        assert ("fps=1" in config["MANGOHUD_CONFIG"].split(",")) == changed
        hashes.append(digest(helper))
        event("proton", label=tag, helper=hashes[-1], options=config["MANGOHUD_CONFIG"])
    assert hashes[0] == hashes[2] and hashes[1] != hashes[0]
    helper.write_text("# user customized\n")
    command("proton", "install", tool, expected="existing limiter helper differs")
    assert helper.read_text() == "# user customized\n"


def main():
    global immutable
    immutable = files(std)
    assert files(base)["vibeshine-core"] == immutable["vibeshine-core"]
    init()
    devices()
    if scenario == "fresh":
        first_install()
    original = generation_status()["active"]
    event(
        "frozen",
        variant=variant,
        scenario=scenario,
        files=immutable,
        graph=original["id"],
    )
    if scenario == "account":
        enrolled = policy_case(original)
        proton_case(original, enrolled)
        assert files(std) == immutable
        event(
            "success",
            variant=variant,
            scenario=scenario,
            immutable=len(immutable),
            shell=digest(host),
            vault_uid=0,
            service_uid=os.geteuid(),
            unrelated_uid="denied",
        )
        return
    if scenario == "adoption":
        previous = Path("/legacy")
        old = files(previous)
        event("adopting", files=old)
        former = subprocess.Popen(
            [previous / "standard/vibeshine-module-state", "protect-core", "0"]
        )
        try:
            wait(former, Path("/run/vibeshine-protected/core.sock").is_socket)
            with serve(
                previous / variant / "vibeshine-core",
                "pre-migration",
                {"VIBESHINE_WEB_DIR": str(previous / variant / "web")},
                legacy=True,
            ) as (admin, _, _):
                setup(admin, legacy=True)
                continuity(admin)
                pairing(admin, "pre-migration", 2)
        finally:
            stop(former)
        # No fixture imports, re-pairing or write to settings after this point.
        with contextlib.closing(sqlite3.connect(db)) as conn:
            assert not conn.execute(
                "SELECT 1 FROM sqlite_schema WHERE name='devices'"
            ).fetchall()
        assert files(previous) == old
        Path("/run/vibeshine-protected/core.sock").unlink(missing_ok=True)
    broker = std / "vibeshine-module-state"
    service = subprocess.Popen([broker, "protect-core", "0"])
    try:
        wait(service, Path("/run/vibeshine-protected/core.sock").is_socket)
        claimed = cli("generation", "status", program=broker)["active"]["modules"]
        mapped = {Path(path).name: v for path, v in mappings(service).items()}
        assert mapped == {
            broker.name: digest(broker),
            **{m["file"]: m["sha256"] for m in claimed.values()},
        }
        event("broker", images=mapped)
        if scenario == "candidate":
            candidate_case(original)
        elif scenario in ("policy", "browser", "adoption"):
            policy_case(original, scenario == "browser")
        elif scenario == "metadata":
            with serve(host, "before-edges") as (admin, _, p):
                setup(admin)
                before = check_running(p, "old-edges")
            assert not (feeds / "edges/objects").exists()
            cli("modules", "update", feed="edges")
            with serve(host, "after-edges") as (admin, _, p):
                continuity(admin)
                after = generation_status()["active"]
                assert check_running(p, "new-edges") == before
                assert set(original["modules"]) == set(after["modules"])
                assert all(
                    item["sha256"] == after["modules"][k]["sha256"]
                    for k, item in original["modules"].items()
                )
                assert any(
                    edge["from"] == "host.encode"
                    for edge in after["modules"]["host.sessions"]["requires"]
                )
                pairing(admin, "metadata", 2)
                event(
                    "metadata-only",
                    changed=len(diff(original["modules"], after["modules"])),
                    sequence=after["sequence"],
                    objects=0,
                    same_images=True,
                )
            rollback(original)
        elif scenario == "updater":
            updates_case(original)
        elif scenario == "recovery":
            recovery_case(original)
        elif scenario == "provider":
            provider_case(original)
        elif scenario == "assets":
            assets_case(original)
        elif scenario == "fresh":
            with serve(host, "fresh-key") as (admin, _, _):
                setup(admin)
                pairing(admin, "fresh-key", 3)
                assert generation_status()["root"] == 2
        elif scenario == "operator":
            operator_case(original)
        elif scenario == "vkms":
            command("proton", "install", "/tmp", expected="tool owner")
            runpy.run_path("/scripts/vkms.py")["exercise"](std, feeds, 0)
        elif scenario == "desktop":
            desktop_case()
        elif scenario == "attached":
            attached_case()
        elif scenario in ("media", "composition", "startup"):
            independent_changes(original, scenario)
        elif scenario == "interfaces":
            interfaces_case(original)
        else:
            raise AssertionError("unknown scenario")
        assert files(std) == immutable
        event(
            "success",
            variant=variant,
            scenario=scenario,
            immutable=len(immutable),
            shell=digest(host),
        )
    finally:
        stop(service)


if __name__ == "__main__":
    main()
