"""Run an independently pinned test seed on a Windows host with its existing vault.

Only the application opens protected values. Check presence by exact key and
retire only the two previously absent records from this short-lived profile.
"""

import argparse
import ctypes
import hashlib
import json
import os
import re
import secrets
import shutil
import sqlite3
import ssl
import subprocess
import sys
import tempfile
import time
from contextlib import closing, contextmanager
from pathlib import Path

import windows_layout
import windows_service as service

OWNER = "builtin:vibeshine-core"


def local_record(db, name):
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as conn:
        (value,) = conn.execute(
            "SELECT value FROM module_records WHERE owner=? AND key=?", (OWNER, name)
        ).fetchone()
        return value


def present(conn, key):
    return (
        conn.execute(
            "SELECT 1 FROM module_records WHERE owner=? AND key=?", (OWNER, key)
        ).fetchone()
        is not None
    )


def machine_vault():
    # Use the broker's CommonApplicationData location, never an environment override.
    path = ctypes.create_unicode_buffer(260)
    if ctypes.windll.shell32.SHGetFolderPathW(None, 0x23, None, 0, path):
        raise OSError("Cannot resolve CommonApplicationData")
    vault = Path(path.value) / "Vibeshine.ProtectedState/protected.sqlite"
    if (
        not vault.is_absolute()
        or not vault.is_file()
        or any(p.is_symlink() or p.is_junction() for p in (vault, *vault.parents))
    ):
        raise ValueError("An existing local Windows vault is required")
    return vault


class Trial:
    def __init__(self, seed):
        import winreg

        try:
            with winreg.OpenKey(
                winreg.HKEY_LOCAL_MACHINE, r"SOFTWARE\Amaterasu\Setup"
            ) as settings:
                if str(winreg.QueryValueEx(settings, "Network")[0]) == "1":
                    raise ValueError(
                        "Desktop network consent is active. Use a disposable VM."
                    )
        except FileNotFoundError:
            pass
        self.seed = seed
        self.vault = machine_vault()
        self.keys = []
        self.host_id = None
        self.locator = secrets.token_bytes(16)

    def connect(self, write=False):
        return closing(
            sqlite3.connect(
                self.vault.as_uri() + ("?mode=rw" if write else "?mode=ro"),
                uri=True,
                timeout=5,
            )
        )

    def prepare(self, profile):
        self.profile = profile
        identity = "identities/" + self.locator.hex()
        with self.connect() as conn:
            if present(conn, identity):
                raise ValueError("test locator is already occupied")
        # Reserve a test-only locator in the empty ordinary database. The host
        # still generates its own identity, key and certificate in the real store.
        with closing(sqlite3.connect(profile)) as conn, conn:
            conn.execute(
                "CREATE TABLE module_records (owner TEXT NOT NULL, key TEXT NOT NULL, value BLOB NOT NULL, PRIMARY KEY(owner,key)) WITHOUT ROWID"
            )
            conn.execute(
                "INSERT INTO module_records VALUES(?,?,?)",
                (OWNER, "identity/locator", self.locator),
            )
        self.keys.append(identity)

    def before_login(self, ca):
        tls = ssl.create_default_context(cadata=ca)
        tls.check_hostname = False
        tls.load_cert_chain("device.pem", "device.key")
        status, info = service.wire["request"](48984, "/serverinfo", tls)
        host_id = info.findtext("uniqueid")
        assert status == 200 and info.findtext("PairStatus") == "1"
        assert re.fullmatch("[a-f0-9]{32}", host_id)
        fingerprint = hashlib.sha256(
            host_id.encode() + ssl.PEM_cert_to_DER_cert(ca)
        ).digest()
        assert local_record(self.profile, "identity/locator") == self.locator
        assert local_record(self.profile, "identity/fingerprint") == fingerprint
        self.claim_account(host_id)

    def claim_account(self, host_id):
        if self.host_id is None:
            account = "admin/" + host_id + "/account-v1"
            with self.connect() as conn:
                assert present(conn, self.keys[0])
                if present(conn, account):
                    raise ValueError("unexpected existing account")
            self.keys.append(account)
            self.host_id = host_id
        assert host_id == self.host_id

    def confirm(self, tag):
        with self.connect() as conn:
            assert len(self.keys) == 2 and all(present(conn, k) for k in self.keys)
        service.event("machine-vault", label=tag, identity=True, account=True)

    def audit(self, host, expected, tag, process, launcher):
        listed = subprocess.check_output(
            [host, "modules", "list"], text=True, timeout=30
        )
        current = {
            key: (int(ver), sha)
            for key, _, _, ver, sha in (r.split("\t") for r in listed.splitlines())
        }
        assert current == {
            k: (item["version"], item["sha256"])
            for k, item in expected["modules"].items()
        }
        if launcher == "shortcut" and tag != "baseline":
            assert process.poll() is None
            service.event(
                "shortcut",
                label=tag,
                sha256=service.digest(host.parent / "Amaterasu.exe"),
            )
        service.event(
            "native-list", label=tag, count=len(current), sequence=expected["sequence"]
        )

    def close(self):
        if not self.keys:
            return
        if local_record(self.profile, "identity/locator") != self.locator:
            raise ValueError("unexpected test profile")
        with self.connect(True) as conn, conn:
            conn.execute("PRAGMA secure_delete=ON")
            conn.execute("BEGIN IMMEDIATE")
            removed = 0
            for key in reversed(self.keys):
                removed += conn.execute(
                    "DELETE FROM module_records WHERE owner=? AND key=?", (OWNER, key)
                ).rowcount
            assert not any(present(conn, k) for k in self.keys)
        service.event("machine-vault-cleanup", created_and_removed=removed)


@contextmanager
def private_install():
    folder = Path(tempfile.mkdtemp(prefix="ama-", dir=windows_layout.profile_directory()))
    try:
        service.event("private-install", directory=str(folder))
        yield folder
    finally:
        # Windows may briefly retain a mapping after the supervisor exits.
        # Retry only removal of this freshly allocated directory, never skip it.
        deadline = time.monotonic() + 15
        while True:
            try:
                shutil.rmtree(folder)
                break
            except PermissionError:
                if time.monotonic() >= deadline:
                    raise
                time.sleep(0.25)
        service.event("private-install-removed", removed=not folder.exists())


def main():
    if (
        sys.platform != "win32"
        or sys.version_info < (3, 12)
        or not __debug__
        or not ctypes.windll.shell32.IsUserAnAdmin()
    ):
        raise RuntimeError(
            "Use elevated native Windows with Python 3.12+ and assertions enabled"
        )
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seed", type=Path, required=True)
    parser.add_argument("--pin", required=True)
    parser.add_argument("--manifest-sha256", required=True)
    parser.add_argument("--proof", type=Path, required=True)
    parser.add_argument(
        "--launcher",
        choices=["direct", "desktop", "portable", "shortcut"],
        default="direct",
    )
    service.add_changes(parser, native=True)
    parser.add_argument("--companions", action="store_true")
    args = parser.parse_args()
    if "candidate" in args.change and (args.change != ["candidate"] or args.launcher != "direct"):
        parser.error("Run the candidate separately with the direct launcher")
    if args.companions and (args.change or args.launcher != "direct"):
        parser.error("Run the companion checks separately")
    seed = args.seed.resolve()
    manifest = seed / "check.sha256"
    if (
        service.digest(manifest) != args.manifest_sha256
        or service.digest(seed / "reference.json") != args.pin
    ):
        raise ValueError("wrong test package")
    expected = {line[66:]: line[:64] for line in manifest.read_text().splitlines()}

    def verify():
        actual = {
            p.relative_to(seed).as_posix(): service.digest(p)
            for p in seed.rglob("*")
            if p.is_file() and p != manifest
        }
        assert actual == expected
        deployment = json.loads((seed / "reference.json").read_bytes())["deployment"]
        assert deployment == {
            k[8:]: v for k, v in actual.items() if k.startswith("package/")
        }
        assert not (seed / "wine-only").exists()
        service.event("verified-native", files=len(deployment), pin=args.pin)

    verify()
    if any(
        k.upper().startswith(("AMATERASU_", "VIBESHINE_", "STREAMING_"))
        for k in os.environ
    ):
        raise ValueError("Expected clean host configuration")
    proof = args.proof.resolve()
    proof.mkdir()
    original = Path.cwd()
    os.environ["PATH"] = str(seed / "client") + os.pathsep + os.environ["PATH"]
    with private_install() as work:
        target = work / "install"
        shutil.copytree(seed / "package", target)
        windows_layout.check_install(target, seed / "feeds")
        local = work / "local"
        local.mkdir()
        os.environ["LOCALAPPDATA"] = str(local)
        if args.companions:
            from windows_companions import exercise

            exercise(target, seed / "feeds")
            verify()
            return
        machine = Trial(seed)
        try:
            service.exercise(
                target,
                seed / "feeds",
                work,
                False,
                args.change,
                seed / "client/receiver.exe",
                proof,
                args.launcher,
                machine=machine,
            )
        finally:
            os.chdir(original)
            machine.close()
    verify()


if __name__ == "__main__":
    main()
