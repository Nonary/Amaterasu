"""Exercise the provisioned executable in a private installation only."""

import json
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import entry_test as trial

WIN = trial.WIN
PLATFORM = "windows" if WIN else "linux"
POLICY = "host.pairing-policy"
EXE = "vibeshine-core.exe" if WIN else "vibeshine-core"
PIN = json.loads((HERE / "pins.json").read_bytes())
OFFERS = HERE / "offers"


class Installed:
    def __init__(self):
        self.package = Path.cwd() / "package"
        shutil.copytree(HERE / "package", self.package)
        self.host = self.package / EXE
        self.seed = self.package / "signed" / "vibeshine-core"
        self.active = None
        self.changed = {POLICY}
        self.streaming = (
            HERE / "client" / ("receiver.exe" if WIN else "receiver")
        ).is_file()
        self.verify()
        if WIN:
            longest = trial.native.windows_layout.check_install(self.package, OFFERS)
            print("Longest native image path:", longest, "UTF-16 units", flush=True)

    def verify(self):
        assert trial.release.digest(self.host) == PIN[PLATFORM]
        assert trial.release.digest(self.seed / "root.json") == PIN["root"]
        assert not any(
            p.suffix.lower() == ".exe" and p != self.host
            for p in self.package.rglob("*")
        )

    def cli(self, *args, fail=False, feed=None):
        self.verify()
        env = os.environ.copy()
        if feed:
            env["AMATERASU_RELEASE_FEED"] = str(OFFERS / str(feed))
        if WIN and args[0] == "modules":
            time.sleep(5)
        result = subprocess.run(
            [self.host, *args],
            capture_output=True,
            text=True,
            timeout=65,
            env=env,
            check=False,
        )
        if fail:
            assert result.returncode != 0 and fail in result.stderr, result.stderr[
                -300:
            ]
            return
        assert result.returncode == 0, result.stderr[-300:]
        return result.stdout

    def status(self):
        return json.loads(self.cli("generation", "status"))

    def stage(self, seq, module=POLICY):
        self.changed = {module}
        # On native Windows exercise the product CLI for the policy update,
        # then use the identical verifier directly for subsequent operations.
        direct = WIN and seq != 3
        if direct:
            report = json.loads(
                self.cli("generation", "inspect", OFFERS / str(seq), module)
            )
        else:
            report = json.loads(self.cli("modules", "check", module, feed=seq))
        assert report["changed"] == [module] and report["next"]["sequence"] == seq
        if direct:
            changed = json.loads(
                self.cli("generation", "stage", OFFERS / str(seq), module)
            )
        else:
            changed = json.loads(self.cli("modules", "update", module, feed=seq))
        assert changed["pending"]["sequence"] == seq and changed["reversible"] == [
            module
        ]
        assert len(list((OFFERS / str(seq) / "objects").iterdir())) == 1
        print("Staged single signed payload", seq, module, flush=True)

    def audit(self, process, label):
        status = self.status()
        active = status["active"]
        assert active["sequence"] == self.expected and status["pending"] is None
        modules = active["modules"]
        if not WIN or label == "baseline":
            listed = {
                row.split("\t")[0]: row.split("\t")[-1]
                for row in self.cli("modules", "list").splitlines()
            }
            assert listed == {k: v["sha256"] for k, v in modules.items()}
        if self.active is not None:
            assert {k: v for k, v in self.active.items() if k not in self.changed} == {
                k: v for k, v in modules.items() if k not in self.changed
            }
        self.active = modules
        if WIN:
            # Restrict inspection to the test executable, including its trial child.
            script = """$ErrorActionPreference='Stop'
            Get-Process -Name 'vibeshine-core' | Where-Object {
                $_.Path -eq $env:TRIAL_HOST
            } | ForEach-Object { $_.Modules | ForEach-Object { $_.FileName } }"""
            output = subprocess.check_output(
                ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", script],
                text=True,
                timeout=25,
                env=dict(os.environ, TRIAL_HOST=str(self.host)),
            )
            paths = {
                Path(p)
                for p in output.splitlines()
                if Path(p).is_relative_to(self.package)
            }
        else:
            task = Path(f"/proc/{process.pid}/task/{process.pid}/children")
            pids = task.read_text().split() or [process.pid]
            paths = set()
            for pid in pids:
                for line in Path(f"/proc/{pid}/maps").read_text().splitlines():
                    fields = line.split(None, 5)
                    if len(fields) == 6 and "x" in fields[1]:
                        paths.add(Path(fields[5]))
        loaded = {p.name: p for p in paths if p.parent.name == active["id"]}
        expected = {
            v["file"]: v["sha256"]
            for v in modules.values()
            if v["kind"] != "data"
            and not any(i["name"] == "release-source" for i in v.get("provides", []))
        }
        self.directory = next(iter(loaded.values())).parent
        assert expected.keys() <= loaded.keys(), expected.keys() - loaded.keys()
        assert all(
            trial.release.digest(loaded[name]) == sha for name, sha in expected.items()
        )
        print(
            label,
            "verified mapped images",
            len(expected),
            "sequence",
            self.expected,
            "root",
            status["root"],
            flush=True,
        )

    def media(self, admin, game, label):
        if not self.streaming or label not in {"final", "encoder", "input", "reverted"}:
            return
        if label == "final":
            trial.wire.setup(admin)
            assert (
                admin.call("/api/config", {"sunshine_name": "Entry Lab"}, "PATCH")[0]
                == 200
            )
        if WIN:
            os.environ["PATH"] = str(HERE / "client") + os.pathsep + os.environ["PATH"]
        keys = trial.wire.stream(
            game,
            label,
            send_keys=not WIN,
            receiver=HERE / "client/receiver.exe" if WIN else None,
        )
        assert any(index >= 10 for index in keys) == (label == "encoder"), keys
        if not WIN:
            result = subprocess.check_output(
                ["/client/input-probe"],
                text=True,
                env=dict(os.environ, LD_LIBRARY_PATH=str(self.directory)),
            ).splitlines()
            assert result[:2] == ["41 true 4 30", "41 false 4 30"]
            assert result[2:] == (
                ["5d true 101 127", "5d false 101 127"]
                if label == "input"
                else ["5d unsupported"] * 2
            )
            print(label, "selected input decoder", result, flush=True)

    def exercise(self, identity):
        def launch(label, seq, limit):
            if WIN:
                time.sleep(8)
            self.expected = seq
            trial.check(
                label,
                trial.NEXT if seq in (3, 4) else trial.BASE,
                limit,
                identity,
                installed=self,
            )

        launch("baseline", 1, 2)
        original = self.status()
        # A missing download and altered payload must leave the selection intact.
        bad = Path.cwd() / "partial"
        bad.mkdir()
        offer = OFFERS / "2"
        shutil.copyfile(offer / "release.json", bad / "release.json")
        self.cli("generation", "stage", bad, fail="Bootstrap failed")
        (bad / "objects").mkdir()
        (obj,) = (offer / "objects").iterdir()
        (bad / "objects" / obj.name).write_bytes(b"altered")
        self.cli("generation", "stage", bad, fail="Bootstrap failed")
        unsigned = json.loads((bad / "release.json").read_bytes())
        unsigned["signatures"] = []
        (bad / "release.json").write_text(json.dumps(unsigned))
        self.cli("generation", "stage", bad, fail="signatures")
        self.cli("generation", "inspect", OFFERS / "4", fail="signature threshold")
        assert self.status() == original
        print(
            "Rejected missing and altered objects, unsigned and wrong-signer offers",
            flush=True,
        )
        self.stage(2)
        # A real storage failure before readiness, without damaging the profile.
        unavailable = Path.cwd() / "unavailable"
        unavailable.write_bytes(b"not a directory")
        self.cli(
            "serve",
            unavailable / "core.sqlite",
            "--init-port",
            "48989",
            fail="Trial failed",
        )
        status = self.status()
        assert (
            status["failed"] == 2
            and status["pending"] is None
            and status["active"] == original["active"]
        )
        self.cli("generation", "stage", OFFERS / "2", fail="stale release sequence")
        launch("recovered", 1, 2)
        self.stage(3)
        launch("updated", 3, 3)
        self.cli("modules", "rollback", POLICY)
        launch("rollback", 1, 2)
        rotated = json.loads(self.cli("generation", "rotate", OFFERS / "rotate"))
        assert rotated["root"] == 2 and rotated["active"] == original["active"]
        self.cli("generation", "inspect", OFFERS / "3", fail="signature threshold")
        self.stage(4)
        launch("restored", 4, 1)
        self.cli("generation" if WIN else "modules", "rollback", POLICY)
        launch("final", 1, 2)
        if self.streaming:
            for seq, label, module in [
                (5, "encoder", "host.encode"),
                (6, "input", "host.input"),
            ]:
                self.stage(seq, module)
                launch(label, seq, 2)
                self.cli("generation" if WIN else "modules", "rollback", module)
                assert self.status()["active"] == original["active"]
                if label == "encoder":
                    self.active = original["active"]["modules"]
            launch("reverted", 1, 2)
        trial.check("linked", None, 2, identity)
        self.verify()
        print("Original production executable unchanged", PIN[PLATFORM], flush=True)


if __name__ == "__main__":
    if WIN:
        with trial.native.private_install() as private:
            try:
                os.chdir(private)
                trial.main(Installed())
            finally:
                os.chdir(HERE)
    else:
        trial.main(Installed())
