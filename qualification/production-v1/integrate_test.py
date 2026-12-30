"""Qualify the coordinated consent, session plan and update release."""

import json
import os
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installed import HERE, OFFERS, WIN, Installed, trial

CHANGES = {
    "host.sdk",
    "runtime.abi",
    "host.plugins",
    "host.audio",
    "host.core",
    "host.updates",
    "host.ui",
    "host.entry",
    "host.runtime",
}


class Integration(Installed):
    def exercise(self, identity):
        self.changed = CHANGES

        def serve(seq, label):
            if WIN:
                time.sleep(8)
            self.expected = seq
            trial.DIST = HERE / ("next-dist" if seq == 13 else "dist")
            trial.check(label, trial.BASE, 2, identity, installed=self)

        serve(1, "baseline")
        first = self.status()["active"]
        self.cli("generation", "rotate", OFFERS / "rotate")
        self.cli(
            "generation",
            "inspect",
            OFFERS / "incompatible",
            fail="incompatible interface",
        )
        self.cli(
            "generation",
            "stage",
            OFFERS / "13",
            "host.entry",
            fail="selection would change other modules",
        )
        assert self.status()["active"] == first
        check = json.loads(self.cli("generation", "stage", OFFERS / "13"))
        assert set(check["reversible"]) == CHANGES
        assert len(list((OFFERS / "13/objects").iterdir())) == len(CHANGES)
        serve(13, "integrated")
        assert {
            k for k, v in first["modules"].items() if self.active[k] != v
        } == CHANGES
        print("Confirmed integrated selection", sorted(CHANGES), flush=True)
        self.cli("generation", "rollback")
        serve(1, "integration-rollback")
        assert self.status()["active"] == first
        self.changed = {"host.input"}
        self.stage(14, "host.input")
        serve(14, "input-probe")
        self.cli("generation", "rollback", "host.input")
        serve(1, "integration-final")
        trial.check("linked", None, 2, identity)
        self.verify()
        print("Integrated release, decoder and rollback confirmed", flush=True)

    def media(self, admin, game, label):
        if label == "baseline":
            trial.wire.setup(admin)
            assert (
                admin.call("/api/config", {"sunshine_name": "Entry Lab"}, "PATCH")[0]
                == 200
            )
        if WIN:
            os.environ["PATH"] = str(HERE / "client") + os.pathsep + os.environ["PATH"]
        if label in ("integrated", "integration-rollback"):
            keys = trial.wire.stream(
                game, label, receiver=HERE / "client/receiver.exe" if WIN else None
            )
            assert all(i < 10 for i in keys)
        if label in ("baseline", "input-probe", "integration-final"):
            probe = HERE / "client" / ("input-probe.exe" if WIN else "input-probe")
            env = os.environ.copy()
            if WIN:
                env["PATH"] = str(self.directory) + os.pathsep + env["PATH"]
            else:
                env["LD_LIBRARY_PATH"] = str(self.directory)
            values = subprocess.check_output(
                [probe], text=True, env=env, timeout=30
            ).splitlines()
            assert values[:2] == ["41 true 4 30", "41 false 4 30"]
            assert values[2:] == (
                ["5d true 101 127", "5d false 101 127"]
                if label == "input-probe"
                else ["5d unsupported"] * 2
            )
            print(label, "selected input decoder", values, flush=True)


if __name__ == "__main__":
    if WIN:
        with trial.native.private_install() as private:
            try:
                os.chdir(private)
                trial.main(Integration())
            finally:
                os.chdir(HERE)
    else:
        trial.main(Integration())
