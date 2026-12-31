"""Apply the Linux Virtual Screen part of a trusted host deployment while idle."""
import argparse
import fcntl
import os
from pathlib import Path
import pwd
import stat
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
SYSTEM = Path("/etc/systemd/system")
LIB = Path("/usr/local/libexec/vibeshine2")
RUN = Path("/run/streaming-host-virtual-screen")
CONTROL = "vibeshine2-core-control"
CAPTURE = "vibeshine2-virtual-capture"
BROKER = "streaming-host-virtual-screen-capture"
GRANT = f"{CAPTURE}@.service.d/control-grant.conf"
MANAGED = f"{CONTROL}@.service.d/managed-helper.conf"
STANDALONE = "vibeshine2-vkms-control.socket"
EPOCH = b"user.streaming_capture_epoch"


def systemctl(*args):
    return subprocess.check_output(["systemctl", *args], text=True).strip()


def show(unit, key):
    return systemctl("show", unit, "-p", key, "--value")


def require(condition, reason):
    if not condition:
        raise RuntimeError(reason)


def user_id(user):
    return int(user) if user.isdecimal() else pwd.getpwnam(user).pw_uid


def expected_files(helpers, shared, uid):
    files = {}
    for name in (BROKER, "vibeshine-vkms", "vibeshine-vkms-peercred"):
        source = helpers / name
        require(not source.is_symlink() and source.is_file() and os.access(source, os.X_OK),
                f"missing executable helper {source}")
        target = LIB / name if name == BROKER else LIB / "vkms" / name
        files[target] = (source.read_bytes(), 0o755)
    broker = files[LIB / BROKER][0]
    require(os.fsencode(RUN / "capture.sock") in broker and EPOCH in broker and
            EPOCH in files[LIB / "vkms/vibeshine-vkms-peercred"][0],
            "capture and control helpers must match the packaged socket and lease protocol")
    for name in ([CONTROL, CAPTURE] if shared else [CAPTURE]):
        source = HERE / "shared-pool" if name == CONTROL else HERE
        for suffix in (".socket", "@.service"):
            unit = name + suffix
            files[SYSTEM / unit] = ((source / unit).read_bytes(), 0o644)
        # Older installations assigned SocketUser directly in the base unit.
        owner = SYSTEM / f"{name}.socket.d/owner.conf"
        if not owner.exists() and not any(
                line.strip().startswith("SocketUser=")
                for path in show(name + ".socket", "DropInPaths").split()
                for line in Path(path).read_text().splitlines()):
            files[owner] = (f"[Socket]\nSocketUser={uid}\n".encode(), 0o644)
    if shared:
        for dropin in (GRANT, MANAGED):
            files[SYSTEM / dropin] = ((HERE / "shared-pool" / dropin).read_bytes(), 0o644)
    return files


def verify(shared, uid):
    sockets = {CAPTURE: (RUN / "capture.sock", "SequentialPacket")}
    if shared:
        sockets[CONTROL] = (RUN / "control.sock", "Stream")
    else:
        sockets[STANDALONE.removesuffix(".socket")] = (Path("/run/vibeshine/vkms-control.sock"), "Stream")
    # After daemon-reload systemd can report the new Listen= value while
    # retaining an open descriptor for the old address until the next stop.
    listeners = set()
    for line in Path("/proc/net/unix").read_bytes().splitlines()[1:]:
        fields = line.split(maxsplit=7)
        if len(fields) == 8 and fields[3] == b"00010000":
            listeners.add((fields[7], fields[4]))
    for name, (path, kind) in sockets.items():
        unit = name + ".socket"
        require(show(unit, "SubState") == "listening" and
                show(unit, "Listen") == f"{path} ({kind})" and
                show(unit, "NeedDaemonReload") == "no" and show(unit, "Accept") == "yes" and
                show(unit, "SocketMode") == "0600" and user_id(show(unit, "SocketUser")) == uid,
                f"incorrect loaded listener {unit}")
        socket_type = b"0001" if kind == "Stream" else b"0005"
        require((os.fsencode(path), socket_type) in listeners, f"no live listener at {path}")
        parent = path.parent.lstat()
        node = path.lstat()
        require(stat.S_ISDIR(parent.st_mode) and parent.st_uid == 0 and not parent.st_mode & 0o022
                and stat.S_ISSOCK(node.st_mode) and node.st_uid == uid
                and stat.S_IMODE(node.st_mode) == 0o600, f"incorrect private socket grant at {path}")
        if name in (CAPTURE, CONTROL):
            require(show(unit, "UnitFileState") == "enabled", f"{unit} disabled at boot")
    worker = CAPTURE + "@verification.service"
    require(f"path={LIB / BROKER} ;" in show(worker, "ExecStart") and
            str(RUN) in show(worker, "ReadWritePaths").split(), "stale capture worker")
    if shared:
        bind = f"{RUN}/control.sock:/run/vibeshine/vkms-control.sock"
        require(any(m.removesuffix(":rbind") == bind for m in show(worker, "BindReadOnlyPaths").split()),
                "missing private control grant in capture worker")
        control = CONTROL + "@verification.service"
        require(f"path={LIB}/vkms/vibeshine-vkms-peercred ;" in show(control, "ExecStart")
                and show(control, "RuntimeMaxUSec") == "infinity", "stale control worker")


def replace(path, data, mode):
    path.parent.mkdir(mode=0o755, parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as tmp:
        try:
            tmp.write(data)
            tmp.flush()
            os.fchmod(tmp.fileno(), mode)
            os.replace(tmp.name, path)
        finally:
            Path(tmp.name).unlink(missing_ok=True)


def changes(files):
    before = {}
    for path, (data, mode) in files.items():
        for directory in path.parents:
            if directory.is_symlink() or directory.exists() and (
                    directory.stat().st_uid != 0 or directory.stat().st_mode & 0o022):
                raise RuntimeError(f"unsafe installation directory {directory}")
        require(not path.is_symlink(), f"unexpected link {path}")
        if path.exists():
            s = path.stat()
            require(stat.S_ISREG(s.st_mode) and s.st_uid == s.st_gid == 0
                    and stat.S_IMODE(s.st_mode) == mode, f"unexpected ownership or mode {path}")
            old = path.read_bytes()
            if old == data:
                continue
            before[path] = (old, mode)
        else:
            before[path] = None
    return before


def deploy(helpers, uid, shared, check=False):
    require(uid > 0 and pwd.getpwuid(uid).pw_uid == uid, "expected a non-root service UID")
    require(shared or (not (SYSTEM / (CONTROL + ".socket")).exists() and not (SYSTEM / GRANT).exists()),
            "existing shared-pool installation cannot be converted to standalone")
    pool = "vibeshine-vkms.service" if shared else "vibeshine2-vkms.service"
    require(show(pool, "ActiveState") == "active", f"provision {pool} before installing capture")
    units = [CAPTURE + ".socket"]
    if shared:
        units.append(CONTROL + ".socket")
    active, enabled = [], []
    for unit in units:
        if show(unit, "LoadState") == "not-found":
            continue
        owner = show(unit, "SocketUser")
        require(not owner or user_id(owner) in (0, uid), f"refusing to reassign {unit}")
        if show(unit, "ActiveState") == "active":
            active.append(unit)
        if show(unit, "UnitFileState") == "enabled":
            enabled.append(unit)
    files = expected_files(helpers, shared, uid)
    before = changes(files)
    if not before:
        try:
            verify(shared, uid)
            return
        except (RuntimeError, FileNotFoundError):
            if check:
                raise
    require(not check, f"deployment required for {list(map(str, before))}")
    for unit in active + ([] if shared else [STANDALONE]):
        require(show(unit, "NConnections") == "0", f"{unit} busy, retry when idle")
    newly_enabled = [unit for unit in units if unit not in enabled]
    written = []
    try:
        # Stop under the old definitions so RemoveOnStop unlinks the old paths.
        if active:
            systemctl("stop", *active)
        for path in before:
            replace(path, *files[path])
            written.append(path)
        systemctl("daemon-reload")
        if newly_enabled:
            systemctl("enable", *newly_enabled)
        systemctl("start", *reversed(units))
        verify(shared, uid)
    except BaseException:
        subprocess.run(["systemctl", "stop", *units], check=False)
        if newly_enabled:
            subprocess.run(["systemctl", "disable", *newly_enabled], check=False)
        for path in reversed(written):
            old = before[path]
            if old is None:
                path.unlink(missing_ok=True)
            else:
                replace(path, *old)
        systemctl("daemon-reload")
        if active:
            systemctl("start", *active)
        raise


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("uid", type=int)
    parser.add_argument("--helpers", type=Path, default=HERE / "helpers")
    parser.add_argument("--pool", choices=("shared", "standalone"))
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    require(os.geteuid() == 0, "run as root from a trusted package")
    shared = args.pool == "shared" if args.pool else (SYSTEM / (CONTROL + ".socket")).exists()
    with open("/run/amaterasu-virtual-screen-install.lock", "a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        deploy(args.helpers, args.uid, shared, args.check)
    print("Verified Virtual Screen listeners and workers for UID", args.uid)
