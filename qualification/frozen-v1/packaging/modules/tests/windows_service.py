"""Windows x64 production entry, real loopback protocol and isolated profile.

For a shared Windows test machine use windows_native.py. This CLI requires a fresh VM. Wine
has a separate, explicitly signed synthetic store and cannot qualify the vault.
"""

import argparse
import hashlib
import json
import os
import runpy
import shutil
import signal
import socket
import sqlite3
import ssl
import subprocess
import sys
import tempfile
from contextlib import closing
from datetime import UTC, datetime, timedelta
from pathlib import Path

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import rsa

HERE = Path(__file__).resolve().parent
wire = runpy.run_path(str(HERE / "wire.py"))
event = wire["event"]
policy = "host.pairing-policy"


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def client(name):
    private = rsa.generate_private_key(public_exponent=65537, key_size=2048)
    subject = x509.Name([x509.NameAttribute(x509.oid.NameOID.COMMON_NAME, name)])
    instant = datetime.now(UTC)
    cert = (
        x509.CertificateBuilder()
        .subject_name(subject)
        .issuer_name(subject)
        .public_key(private.public_key())
        .serial_number(x509.random_serial_number())
        .not_valid_before(instant - timedelta(minutes=5))
        .not_valid_after(instant + timedelta(hours=1))
        .sign(private, hashes.SHA256())
    )
    Path(name + ".pem").write_bytes(cert.public_bytes(serialization.Encoding.PEM))
    Path(name + ".key").write_bytes(
        private.private_bytes(
            serialization.Encoding.PEM,
            serialization.PrivateFormat.PKCS8,
            serialization.NoEncryption(),
        )
    )
    return cert.public_bytes(serialization.Encoding.DER)


def stop_wine_host(host):
    # Only reachable in the isolated PID namespace from wine.sh. A trial
    # can have a supervisor and a running copy, both mapping the same PE.
    # Reap exactly those two images without launching another Windows task.
    if host != Path("/tmp/install/vibeshine-core.exe") or HERE != Path("/scripts"):
        raise ValueError("expected a private Wine test installation")
    import select

    stopped = 0
    for memory in Path("/proc").glob("[0-9]*/maps"):
        try:
            descriptor = os.pidfd_open(int(memory.parent.name))
            try:
                image = str(host)
                if not any(
                    row.split(None, 5)[-1] == image
                    for row in memory.read_text().splitlines()
                ):
                    continue
                signal.pidfd_send_signal(descriptor, signal.SIGKILL)
                if not select.select([descriptor], [], [], 5)[0]:
                    raise TimeoutError("Wine test service did not exit")
                stopped += 1
            finally:
                os.close(descriptor)
        except (FileNotFoundError, ProcessLookupError, PermissionError):
            continue
    event("wine-stop", mapped_processes=stopped)


def paths_in_processes(host, wine):
    if wine:
        # Only mapping names under this prefix's copied installation.
        paths = set()
        for memory in Path("/proc").glob("[0-9]*/maps"):
            try:
                for line in memory.read_text().splitlines():
                    fields = line.split(None, 5)
                    if len(fields) == 6 and fields[5].startswith(
                        str(host.parent) + "/"
                    ):
                        paths.add(Path(fields[5]))
            except (FileNotFoundError, ProcessLookupError, PermissionError):
                continue
        return paths
    code = """$ErrorActionPreference='Stop'
    Get-Process -Name 'vibeshine-core' | ForEach-Object {
        $_.Modules | ForEach-Object { $_.FileName }
    }"""
    output = subprocess.check_output(
        ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", code], text=True
    )
    return {
        Path(row.strip())
        for row in output.splitlines()
        if Path(row.strip()).is_relative_to(host.parent)
    }


def fresh_desktop_profile(wine):
    if wine:
        output = subprocess.check_output(
            ["wine", "cmd.exe", "/d", "/c", "echo", "%LOCALAPPDATA%"],
            text=True,
            timeout=20,
        )
        local = Path(
            subprocess.check_output(
                ["winepath", "-u", output.strip()], text=True, timeout=20
            ).strip()
        ).resolve()
        if not local.is_relative_to(Path("/tmp/wine/drive_c/users")):
            raise ValueError("expected the disposable Wine user's local profile")
    else:
        local = Path(os.environ["LOCALAPPDATA"])
    if not local.is_absolute() or not local.is_dir():
        raise ValueError("missing disposable local profile")
    directory = local / "Amaterasu"
    # Both the VM and the process-local shared-machine profile must be fresh.
    directory.mkdir(mode=0o700, exist_ok=False)
    return directory / "state.sqlite"


def exercise(
    root,
    feeds,
    work,
    wine,
    changes=(),
    receiver=None,
    proof=None,
    launcher="direct",
    *,
    machine=None,
):
    host = root / "vibeshine-core.exe"

    def windows(path):
        return "Z:" + str(path).replace("/", "\\") if wine else str(path)

    def program_files():
        return {
            p.relative_to(root).as_posix(): digest(p)
            for p in root.rglob("*")
            if p.is_file() and p.relative_to(root).parts[0] != "generations"
        }

    prefix = ["wine", host] if wine else [host]

    def cli(*args):
        return json.loads(subprocess.check_output([*prefix, *args], timeout=35))

    def status():
        return cli("generation", "status")

    script = root / "Amaterasu.cmd"
    if launcher != "direct":
        source = (
            Path("/portable.cmd") if wine else HERE.parents[1] / "windows/Amaterasu.cmd"
        )
        shutil.copyfile(
            source if machine is None else machine.seed / "shortcut/Amaterasu.cmd",
            script,
        )
        if launcher == "shortcut":
            shutil.copyfile(
                machine.seed / "shortcut/Amaterasu.exe", root / "Amaterasu.exe"
            )
    initial = program_files()
    event(
        "windows-install",
        wine=wine,
        shell=initial[host.name],
        count=len(initial),
        launcher=launcher,
        script=initial.get(script.name),
    )
    # No other host may be present on the private test desktop.
    for port in (48989, 48984, 48990):
        with socket.socket() as probe:
            probe.bind(("127.0.0.1", port))
    os.chdir(work)
    db = (
        work / "profile.sqlite" if launcher == "direct" else fresh_desktop_profile(wine)
    )
    with closing(sqlite3.connect(db)) as conn:
        conn.execute("CREATE TABLE devices(cert BLOB PRIMARY KEY NOT NULL)")
        conn.execute("INSERT INTO devices VALUES (?)", (client("device"),))
        conn.commit()
    plan = None
    count = 4
    if list(changes) == ["candidate"]:
        plan = json.loads((feeds / "candidate.json").read_bytes())
        count = max(count, plan.get("pairing_limit", 0) + 1)
    for idx in range(1, count + 1):
        client("astra-device" + str(idx))
    if machine:
        machine.prepare(db)
    seed = status()["active"]
    if wine:
        (work / "allow-synthetic-state").touch(exist_ok=False)
        original = cli(
            "generation", "stage", windows(feeds / "test-storage"), "host.plugin-broker"
        )["pending"]
        assert {
            m
            for m in original["modules"]
            if seed["modules"].get(m) != original["modules"][m]
        } == {"host.plugin-broker"}
    else:
        original = seed
    identity = None
    baseline = None
    field = "pairing_max_pending"
    addon = "host.astra.example"
    if len(set(changes)) != len(changes) or (
        set(changes) & {addon, "contracts", "rotation", "without-grant"}
        and len(changes) != 1
    ):
        raise ValueError("run additions, contracts and rotation separately")

    def offer(name):
        return feeds / (("test-" if wine else "") + name)

    def stage(folder, changed):
        before = status()["active"]["modules"]
        env = dict(os.environ, AMATERASU_RELEASE_FEED=windows(folder))
        only = changed if len(changed) == 1 else []
        subprocess.run(
            [*prefix, "modules", "update", *only],
            env=env,
            check=True,
            stdout=subprocess.DEVNULL,
            timeout=45,
        )
        candidate = status()["pending"]
        after = candidate["modules"]
        assert {
            m for m in set(before) | set(after) if before.get(m) != after.get(m)
        } == set(changed)
        payloads = {after[m]["sha256"]: after[m]["size"] for m in changed if m in after}
        assert {
            f.name: f.stat().st_size for f in (folder / "objects").glob("*")
        } == payloads
        event("windows-stage", name=folder.name, changed=changed, payloads=payloads)
        return candidate

    def reject(name, reason, *args):
        before = status()
        out = subprocess.run(
            [*prefix, "generation", "stage", windows(offer(name)), *args],
            check=False,
            capture_output=True,
            timeout=35,
        )
        assert out.returncode and reason in out.stderr.decode(errors="replace"), (
            out.stderr[:512]
        )
        assert status() == before
        event("windows-rejected", name=name, reason=reason)

    def plans():
        yield "baseline", 2, None, original
        if plan is not None:
            candidate = stage(offer("candidate"), plan["changed"])
            assert candidate != original
            yield "candidate", plan.get("pairing_limit"), None, candidate
            assert cli("generation", "rollback")["active"] == original
            yield "rollback", 2, None, original
            return
        if not changes:
            # The Wine CLI runs these against the same original selection
            # before that harness introduces its synthetic store.
            if not wine:
                for name, error in (
                    ("unsigned", "missing or excessive signatures"),
                    ("wrong-role", "artifact signature threshold"),
                    ("wrong-project", "release signature threshold"),
                    ("altered", "digest mismatch for host.pairing-policy"),
                    ("missing", "missing provider"),
                    ("incompatible", "incompatible interface"),
                ):
                    reject(name, error)
            yield (
                "upgrade",
                3,
                policy,
                stage(offer("policy" if wine else "three"), [policy]),
            )
            assert cli("generation", "rollback", policy)["active"] == original
            yield "rollback", 2, policy, original
            failed = stage(offer("bad-start"), [policy])
            yield "failed-start", 2, policy, original
            assert status()["failed"] == failed["sequence"]
        for component in changes:
            if component == "startup":
                entry = "host.entry"
                yield "startup-before", 2, entry, original
                yield "startup-changed", 2, entry, stage(offer("startup"), [entry])
                assert cli("generation", "rollback", entry)["active"] == original
                yield "startup-rollback", 2, entry, original
                continue
            if component == "contracts":
                config = "host.config"
                for bad, reason in (
                    ("bad-major", "incompatible interface"),
                    ("old-major", "incompatible interface"),
                    ("bad-link", "incompatible native linkage"),
                    ("destructive", "state is not reversible"),
                ):
                    reject(bad, reason)
                yield (
                    "old-reader",
                    3,
                    policy,
                    stage(offer("policy" if wine else "three"), [policy]),
                )
                assert cli("generation", "rollback", policy)["active"] == original
                yield "new-reader", 2, config, stage(offer("reader"), [config])
                assert cli("generation", "rollback", config)["active"] == original
                reject("new-major", "change other modules", config)
                yield (
                    "new-major",
                    3,
                    config,
                    stage(offer("new-major"), [config, policy]),
                )
                single = subprocess.run(
                    [*prefix, "generation", "rollback", config],
                    check=False,
                    capture_output=True,
                    timeout=35,
                )
                assert single.returncode and b"change other modules" in single.stderr
                assert cli("generation", "rollback")["active"] == original
                yield "contracts-restored", 2, config, original
                continue
            if component == "rotation":
                rotated = cli("generation", "rotate", windows(offer("rotation")))
                assert rotated["root"] == 2 and rotated["active"] == original
                reject("retired", "release signature threshold")
                yield (
                    "post-rotation",
                    3,
                    policy,
                    stage(offer("after-rotation"), [policy]),
                )
                assert cli("generation", "rollback", policy)["active"] == original
                assert status()["root"] == 2
                yield "rotation-restored", 2, policy, original
                continue
            if component == "without-grant":
                assert machine and addon not in original["modules"]
                restricted = stage(offer(component), [addon])
                assert restricted["modules"][addon]["grants"] == ["native"]
                # The entry enforces registration policy before readiness.
                # Require automatic recovery and the specific rejection cause.
                yield "without-grant", 2, addon, original
                assert status()["failed"] == restricted["sequence"]
                yield "grant-restart", 2, addon, original
                continue
            if component == addon:
                assert addon not in original["modules"]
                for path in [host, *(root / "signed/vibeshine-core/objects").iterdir()]:
                    assert addon.encode() not in path.read_bytes()
                yield "absent", 2, addon, original
                added = stage(offer("provider"), [addon])
                yield "added", 2, addon, added
                yield "removed", 2, addon, stage(offer("removal"), [addon])
                reject("lost-state", "cannot read retained state", addon)
                assert cli("generation", "rollback", addon)["active"] == added
                yield "restored", 2, addon, added
                continue
            yield component + "-before", 2, component, original
            yield (
                component + "-changed",
                2,
                component,
                stage(offer(component), [component]),
            )
            assert cli("generation", "rollback", component)["active"] == original
            yield component + "-rollback", 2, component, original

    enrolled = None
    for tag, limit, component, expected in plans():
        changed = tag.endswith("-changed") or tag in (
            "added",
            "restored",
            "new-reader",
            "new-major",
        )
        output = work / (tag + ".log")
        if launcher == "direct":
            invocation = [*prefix, "serve", windows(db), "--init-port", "48989"]
        elif launcher == "shortcut" and tag != "baseline":
            invocation = [root / "Amaterasu.exe"]
        elif launcher == "desktop" and tag != "baseline":
            # Exercise the shortcut's exact target with no arguments beyond
            # serve. A portable first launch initialized the persistent port.
            invocation = [*prefix, "serve"]
        else:
            invocation = [
                "cmd.exe",
                "/d",
                "/c",
                windows(script),
                "--init-port",
                "48989",
            ]
            if wine:
                invocation.insert(0, "wine")
        with output.open("wb") as stream:
            p = subprocess.Popen(
                invocation,
                creationflags=0 if wine else subprocess.CREATE_NEW_PROCESS_GROUP,
                stdout=stream,
                stderr=stream,
                stdin=subprocess.DEVNULL,
            )
            try:
                ca = wire["wait_for_host"](p)
                current = status()
                assert current["active"] == expected and current["pending"] is None
                tls = ssl.create_default_context(cadata=ca)
                tls.check_hostname = False
                admin = wire["Admin"](("127.0.0.1", 48990), tls)
                if machine:
                    machine.before_login(ca)
                admin.login()
                if machine:
                    machine.confirm(tag)
                event(
                    "windows-listener",
                    label=tag,
                    https=48984,
                    console=48990,
                    logged_address="Web console https://127.0.0.1:48990/"
                    in output.read_bytes().decode(errors="replace"),
                )
                if tag == "baseline":
                    wire["setup"](admin)
                wire["continuity"](admin)
                client_tls = ssl.create_default_context(cadata=ca)
                client_tls.check_hostname = False
                client_tls.load_cert_chain("device.pem", "device.key")
                code, info = wire["request"](48984, "/serverinfo", client_tls)
                assert code == 200 and info.findtext("PairStatus") == "1"
                device = wire["original_device"](admin, tag, enrolled)
                actual = (
                    wire["sha"](ssl.PEM_cert_to_DER_cert(ca)),
                    info.findtext("uniqueid"),
                    device["uuid"],
                )
                if identity is None:
                    identity = actual
                assert identity == actual
                images = {
                    path.name: digest(path)
                    for path in paths_in_processes(host, wine)
                    if path.suffix.lower() in (".exe", ".dll")
                }
                allowed = {m["file"]: m["sha256"] for m in expected["modules"].values()}
                allowed[host.name] = initial[host.name]
                if machine:
                    machine.audit(host, expected, tag, p, launcher)
                assert all(allowed.get(k) == v for k, v in images.items()), set(
                    images
                ) - set(allowed)
                for key in (
                    "host.entry",
                    "host.enrollment",
                    "host.plugin-broker",
                    "host.identity",
                    "host.config",
                ):
                    assert expected["modules"][key]["file"] in images, (
                        key,
                        sorted(images),
                    )
                if baseline is None:
                    baseline = images
                delta = {
                    k
                    for k in set(images) | set(baseline)
                    if images.get(k) != baseline.get(k)
                }
                if tag == "candidate":
                    # No unrelated loaded image may change, even in a multi-module offer.
                    permitted = {
                        graph["modules"][key]["file"]
                        for key in plan["changed"]
                        for graph in (original, expected)
                        if key in graph["modules"]
                    }
                    assert delta <= permitted, delta - permitted
                else:
                    assert delta == (
                        {expected["modules"][component]["file"]} if changed else set()
                    ), delta
                if component == addon:
                    form = wire["inspect_extension"](
                        admin, client_tls, tag, {"added": "1", "restored": "3"}.get(tag)
                    )
                    listing = subprocess.check_output(
                        [*prefix, "modules", "list"], text=True, timeout=35
                    )
                    assert (addon in listing) == changed
                    if tag == "without-grant":
                        reason = "Unapproved or conflicting project session provider"
                        trace = output.read_bytes()
                        assert reason.encode() in trace and b"Trial failed" in trace
                        event(
                            "grant-recovery",
                            reason=reason,
                            failed=current["failed"],
                            active=current["active"]["sequence"],
                        )
                    if tag == "added":
                        for value, code in ((4, 400), (3, 200)):
                            assert (
                                admin.call(
                                    "/api/plugins/settings/" + addon,
                                    {
                                        "revision": form["revision"],
                                        "values": {"level": value},
                                    },
                                    "PUT",
                                )[0]
                                == code
                            )
                        assert wire["extension_action"](client_tls) == (200, "astra-3")
                elif tag.startswith("startup-"):
                    wire["announcement"](output, tag, changed)
                    wire["pairing"](admin, tag, 2)
                elif component in ("host.entry", "host.sessions", "host.enrollment"):
                    wire["composition"](
                        prefix, admin, client_tls, tag, component, changed
                    )
                elif component == "host.remote-sessions":
                    titles = wire["titles"](client_tls, tag)
                    assert ("Remote Keyboard and Mouse" in titles) == changed
                    assert ("Remote Input" in titles) != changed
                elif component == "host.release-client":
                    report = cli("modules", "updater", "status")
                    assert report["client_revision"] == (2 if changed else 1)
                    size = report.get("active_bytes")
                    assert size == (
                        sum(m["size"] for m in expected["modules"].values())
                        if changed
                        else None
                    )
                    event(
                        "windows-updater",
                        label=tag,
                        revision=report["client_revision"],
                        size=size,
                    )
                elif component == "host.encode":
                    keys = wire["stream"](
                        client_tls, tag, receiver=receiver, proof=proof
                    )
                    assert any(i >= 10 for i in keys) == changed, keys
                if plan is not None:
                    wire["titles"](client_tls, tag)
                    if "pairing_limit" in plan:
                        wire["pairing"](admin, tag, limit)
                else:
                    if not changes and tag == "upgrade":
                        enrolled = wire["pairing"](admin, tag, limit, enroll_third=True)
                    elif (
                        not changes
                        or tag == "baseline"
                        or component in (policy, "host.config")
                    ):
                        wire["pairing"](admin, tag, limit)
                    has_control = limit == 3 and tag != "new-major"
                    assert admin.get("/api/config").get(field) == (
                        3 if has_control else None
                    )
                    assert admin.call("/api/config", {field: 4}, "PATCH")[0] == 400
                    if has_control:
                        assert admin.call("/api/config", {field: 1}, "PATCH")[0] == 200
                        wire["pairing"](admin, "configured", 1)
                        assert admin.call("/api/config", {field: 3}, "PATCH")[0] == 200
                    else:
                        assert admin.call("/api/config", {field: 3}, "PATCH")[0] == 400
                event(
                    "windows-service",
                    label=tag,
                    identity=identity,
                    limit=limit,
                    images=images,
                    selection=expected["id"],
                    native=not wine,
                    synthetic_storage=wine,
                )
            except Exception:
                if proof and proof.is_dir():
                    (proof / output.name).write_bytes(output.read_bytes())
                diagnostics = [
                    line
                    for line in output.read_bytes()
                    .decode(errors="replace")
                    .splitlines()
                    if "Trial " in line
                    or "Bootstrap failed" in line
                    or "Web console " in line
                ]
                print("\n".join(diagnostics[-10:]), file=sys.stderr)
                print(
                    output.read_bytes()[-1200:].decode(errors="replace"),
                    file=sys.stderr,
                )
                raise
            finally:
                if wine:
                    stop_wine_host(host)
                elif p.poll() is None:
                    if launcher == "shortcut" and tag != "baseline":
                        # The GUI has no shared console for CTRL_BREAK. Limit
                        # teardown to the test wrapper and its own descendants.
                        subprocess.run(
                            ["taskkill", "/T", "/F", "/PID", str(p.pid)],
                            check=True,
                            capture_output=True,
                            timeout=15,
                        )
                        event("shortcut-stop", label=tag, tree_closed=True)
                    else:
                        p.send_signal(signal.CTRL_BREAK_EVENT)
                try:
                    p.wait(timeout=15)
                except subprocess.TimeoutExpired:
                    if not wine:
                        subprocess.run(
                            ["taskkill", "/T", "/F", "/PID", str(p.pid)],
                            check=False,
                            timeout=15,
                        )
                    else:
                        p.kill()
                    p.wait(timeout=5)
                    raise
        assert program_files() == initial
    event("windows-frozen", files=len(initial), unchanged=True, native=not wine)


def add_changes(parser, *, native=False):
    parser.add_argument(
        "--change",
        choices=(
            "host.encode",
            "host.remote-sessions",
            "host.release-client",
            "host.astra.example",
            "host.entry",
            "host.sessions",
            "host.enrollment",
            "contracts",
            "rotation",
            "startup",
            "candidate",
            *(("without-grant",) if native else ()),
        ),
        action="append",
        default=[],
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    add_changes(parser)
    parser.add_argument(
        "--launcher", choices=("direct", "portable", "desktop"), default="direct"
    )
    parser.add_argument("--receiver", type=Path)
    parser.add_argument("--proof", type=Path)
    if sys.platform != "win32":
        if (
            HERE != Path("/scripts")
            or os.environ.get("WINEPREFIX") != "/tmp/wine"
            or os.environ["HOME"] != "/home/test"
        ):
            raise ValueError("Wine test is allowed only inside wine.sh")
        work = Path("/tmp/amaterasu-disposable-fixture")
        work.mkdir(mode=0o700)
        args = parser.parse_args()
        exercise(
            Path("/tmp/install"),
            Path("/feeds"),
            work,
            True,
            args.change,
            args.receiver,
            args.proof,
            args.launcher,
        )
        return

    parser.add_argument("--disposable-vm", action="store_true", required=True)
    parser.add_argument("--package", type=Path, required=True)
    parser.add_argument("--reference", type=Path, required=True)
    parser.add_argument("--feeds", type=Path, required=True)
    parser.add_argument("--pin", required=True)
    args = parser.parse_args()
    if "candidate" in args.change and args.change != ["candidate"]:
        parser.error("run the release candidate in a separate VM")
    if "host.encode" in args.change and not args.receiver:
        parser.error("supply the Windows Moonlight receiver")
    sys.path.insert(0, str(HERE))
    import qualify
    import windows_layout

    if not __debug__:
        raise ValueError("assertions are required for this gate")
    qualify.verify(args.package, args.reference, args.pin, platform="windows")
    if (Path(os.environ["PROGRAMDATA"]) / "Vibeshine.ProtectedState").exists():
        raise ValueError("use a fresh elevated Windows VM without an existing vault")
    if any(
        k.upper().startswith(("AMATERASU_", "VIBESHINE_", "STREAMING_"))
        for k in os.environ
    ):
        raise ValueError("use a clean environment without host configuration")
    with tempfile.TemporaryDirectory(
        prefix="ama-", dir=windows_layout.profile_directory()
    ) as folder:
        previous = Path.cwd()
        try:
            target = Path(folder) / "install"
            shutil.copytree(args.package, target)
            windows_layout.check_install(target, args.feeds)
            exercise(
                target,
                args.feeds.resolve(),
                Path(folder),
                False,
                args.change,
                args.receiver.resolve() if args.receiver else None,
                args.proof.resolve() if args.proof else None,
                args.launcher,
            )
        finally:
            os.chdir(previous)
    qualify.verify(args.package, args.reference, args.pin, platform="windows")


if __name__ == "__main__":
    main()
