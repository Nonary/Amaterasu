"""Stop a private stage after it creates files and before selection is committed."""

import json
import os
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installed import HERE, OFFERS, WIN, Installed, trial


def run():
    host = Installed()
    before = host.status()
    for name, reason in [
        ("publisher", "publisher, platform or privilege mismatch"),
        ("platform", "incompatible release"),
    ]:
        host.cli("generation", "stage", HERE / "reject" / name, fail=reason)
        assert host.status() == before
        print("Rejected", name, reason, flush=True)
    host.cli("generation", "rotate", OFFERS / "rotate")
    before = host.status()
    root = (
        host.package / "generations" if WIN else Path("/var/lib/amaterasu-generations")
    )
    (record,) = root.rglob("selection.json")
    folder = record.parent
    assert not list(folder.glob(".stage-*"))
    with subprocess.Popen(
        [host.host, "generation", "stage", OFFERS / "5"], stdout=subprocess.DEVNULL
    ) as child:
        try:
            end = time.monotonic() + 60
            while child.poll() is None and time.monotonic() < end:
                if any(any(d.iterdir()) for d in folder.glob(".stage-*")):
                    child.kill()
                    break
            else:
                raise AssertionError("missed staging window")
        finally:
            if child.poll() is None:
                child.kill()
        assert child.wait(timeout=10) != 0
    (draft,) = folder.glob(".stage-*")
    files = len(list(draft.iterdir()))
    assert files and host.status() == before and not draft.exists()
    status = json.loads(host.cli("generation", "stage", OFFERS / "5", "host.encode"))
    assert status["pending"]["sequence"] == 5 and status["active"] == before["active"]
    print(
        "Interrupted stage",
        files,
        "files, original selection intact, draft cleaned, retry pending",
        flush=True,
    )
    host.verify()


if __name__ == "__main__":
    if WIN:
        with trial.native.private_install() as private:
            try:
                os.chdir(private)
                run()
            finally:
                os.chdir(HERE)
    else:
        run()
