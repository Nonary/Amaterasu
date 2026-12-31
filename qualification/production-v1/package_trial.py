"""Exercise a current signed host seed and a single pairing settings offer."""
import json
import os
from pathlib import Path
import shutil
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installed import HERE, OFFERS, POLICY, WIN, Installed, trial


class PackageTrial(Installed):
    def exercise(self, identity):
        if (OFFERS / "console").is_dir():
            return self.console_upgrade(identity)
        first = self.status()["active"]
        self.expected = first["sequence"]
        trial.check("baseline", trial.BASE, 2, identity, installed=self)
        runtime = OFFERS / "runtime"
        if runtime.is_dir():
            report = json.loads(self.cli("generation", "inspect", runtime))
            self.changed = set(report["changed"])
            assert {"host.entry", "host.core", "host.runtime"} <= self.changed
            self.cli("generation", "stage", runtime, "host.core",
                     fail="selection would change other modules")
            assert self.status()["active"] == first
            staged = json.loads(self.cli("generation", "stage", runtime))
            self.expected = staged["pending"]["sequence"]
            trial.DIST = HERE / "next-dist"
            trial.check("runtime", trial.BASE, 2, identity, installed=self)
            first = self.status()["active"]
            self.changed = {POLICY}
        feed = self.package / "updates"
        shutil.copytree(OFFERS / "policy", feed)
        payload, = (feed / "objects").iterdir()
        data = payload.read_bytes()
        payload.write_bytes(data + b"!")
        self.cli("modules", "update", POLICY, fail="rejected")
        assert self.status()["active"] == first and self.status()["pending"] is None
        payload.write_bytes(data)
        report = json.loads(self.cli("modules", "check", POLICY))
        assert report["changed"] == [POLICY]
        self.expected = report["next"]["sequence"]
        staged = json.loads(self.cli("modules", "update", POLICY))
        assert staged["reversible"] == [POLICY]
        assert staged["pending"]["sequence"] == self.expected
        trial.check("policy", trial.NEXT, 2, identity, installed=self, maximum=8)
        self.cli("modules", "rollback", POLICY)
        self.expected = first["sequence"]
        trial.check("reverted", trial.BASE, 2, identity, installed=self)
        assert self.status()["active"] == first
        self.cli("generation", "stage", feed, fail="stale release sequence")
        trial.check("linked", None, 2, identity)
        self.verify()
        print("Verified policy activation, streaming, rollback, replay rejection and state continuity")

    def console_upgrade(self, identity):
        # Existing signed installation with the bounded 1..8 pairing setting.
        saved = json.loads(self.cli("modules", "updater", "policy", "off"))
        assert saved["mode"] == "off"
        self.expected = self.status()["active"]["sequence"]
        trial.check("baseline", trial.NEXT, 2, identity, installed=self, maximum=8)
        runtime = OFFERS / "runtime"
        change = json.loads(self.cli("generation", "inspect", runtime))
        self.changed = set(change["changed"])
        assert {"host.entry", "host.core", "host.runtime"} <= self.changed
        assert not {"host.ui", POLICY}.intersection(self.changed)
        self.cli("generation", "stage", runtime, "host.entry", fail="selection would change other modules")
        self.expected = change["next"]["sequence"]
        self.cli("modules", "update", feed="runtime")
        trial.check("runtime", trial.NEXT, 2, identity, installed=self, maximum=8)
        self.changed = {"host.ui"}
        state = self.status()
        previous = state["active"]
        assert state["reversible"] == ["host.ui"]
        self.expected = state["pending"]["sequence"]
        original = trial.DIST
        trial.DIST = HERE / "next-dist"
        trial.check("console", trial.NEXT, 2, identity, installed=self, maximum=8)
        # The administrator selected rollback while the new process was running.
        assert self.status()["active"] == previous
        self.expected = previous["sequence"]
        trial.DIST = original
        trial.check("reverted", trial.NEXT, 2, identity, installed=self, maximum=8)
        self.cli("generation", "stage", OFFERS / "console", fail="stale release sequence")
        trial.check("linked", None, 2, identity)
        self.verify()
        print("Verified authenticated console staging, rollback, replay rejection and streaming")

    @staticmethod
    def manage(admin, action=None):
        endpoint = "/api/core-updates"
        if action:
            code, _ = admin.call(endpoint, {"action": action, "id": "amaterasu.host"})
            assert code in (200, 202), (action, code)
        deadline = time.monotonic() + 35
        while time.monotonic() < deadline:
            data = admin.get(endpoint)
            assert not data["error"], data["error"]
            if not data["busy"] and data["report"]:
                report = data["report"]
                assert report["mode"] == "off"
                rows = {m["id"]: m for m in report["modules"]}
                assert "host.management.console" not in rows
                assert rows["host.input.pointer"]["configured"]
                return rows["amaterasu.host"]
            time.sleep(0.1)
        raise AssertionError("host updater did not answer")

    def manage_console(self, admin, label):
        if label == "runtime":
            row = self.manage(admin)
            assert row["selected"] == str(self.expected) and not row["error"], row
            feed = self.package / "updates"
            shutil.copytree(OFFERS / "console", feed)
            payload, = (feed / "objects").iterdir()
            data = payload.read_bytes()
            payload.write_bytes(data + b"!")
            failed = self.manage(admin, "update")
            assert failed["error"] and str(feed) not in failed["error"]
            assert self.status()["pending"] is None
            payload.write_bytes(data)
            self.cli("modules", "check", "host.core", fail="rejected")
            offered = self.manage(admin, "check")
            assert offered["deployment"]["changes"] == ["host.ui"], offered
            staged = self.manage(admin, "update")
            assert staged["selected"] == offered["available"] and staged["can_rollback"]
            assert staged["deployment"]["restart"] and not staged["error"]
            assert staged["deployment"]["running"] == row["selected"]
            assert self.status()["active"]["sequence"] == self.expected
        elif label == "console":
            row = self.manage(admin)
            assert row["selected"] == str(self.expected) and row["can_rollback"], row
            assert not row["deployment"]["restart"]
            reverted = self.manage(admin, "rollback")
            assert reverted["deployment"]["restart"] and not reverted["error"]
            assert reverted["deployment"]["running"] == row["selected"]
            assert reverted["selected"] != row["selected"]

    def media(self, admin, game, label):
        if label == "baseline":
            trial.wire.setup(admin)
            assert admin.call("/api/config", {"sunshine_name": "Entry Lab"}, "PATCH")[0] == 200
        if (OFFERS / "console").is_dir():
            self.manage_console(admin, label)
        if WIN:
            os.environ["PATH"] = str(HERE / "client") + os.pathsep + os.environ["PATH"]
        trial.wire.stream(game, label, receiver=HERE / "client/receiver.exe" if WIN else None)


if __name__ == "__main__":
    if WIN:
        with trial.native.private_install() as private:
            try:
                os.chdir(private)
                trial.main(PackageTrial())
            finally:
                os.chdir(HERE)
    else:
        trial.main(PackageTrial())
