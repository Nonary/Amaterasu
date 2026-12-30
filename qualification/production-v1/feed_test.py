"""Select, update and retire an unknown native release provider on the same shell."""

import json
import os
import shutil
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installed import HERE, OFFERS, PLATFORM, WIN, Installed, trial

SOURCE = "host.stable-channel"
ENTRY = "host.entry"


class FeedTrial(Installed):
    def exercise(self, identity):
        self.streaming = False
        self.changed = {ENTRY}

        def serve(seq, label):
            if WIN:
                time.sleep(8)
            self.expected = seq
            trial.check(label, trial.BASE, 2, identity, installed=self)

        def activate(seq, module):
            self.changed = {module}
            path = OFFERS / str(seq)
            assert len(list((path / "objects").glob("*"))) == (0 if seq == 12 else 1)
            status = json.loads(self.cli("generation", "stage", path, module))
            assert (
                status["reversible"] == [module]
                and status["pending"]["sequence"] == seq
            )
            serve(seq, "feed-" + str(seq))

        def use(seq, directory):
            feed = Path.cwd() / ("lookup-" + str(seq))
            target = feed / directory
            target.mkdir(parents=True)
            shutil.copyfile(OFFERS / str(seq) / "release.json", target / "release.json")
            os.environ["AMATERASU_RELEASE_PROVIDER"] = SOURCE
            try:
                report = json.loads(self.cli("modules", "check", feed=feed))
                assert not report["changed"] and report["next"]["sequence"] == seq
            finally:
                del os.environ["AMATERASU_RELEASE_PROVIDER"]
            print("Selected provider", SOURCE, seq, directory, flush=True)

        serve(1, "baseline")
        assert SOURCE not in self.active
        self.cli("generation", "rotate", OFFERS / "rotate")
        activate(7, ENTRY)
        activate(8, SOURCE)
        use(8, "stable")
        activate(9, SOURCE)
        use(9, "stable")
        self.cli("generation", "rollback", SOURCE)
        serve(8, "source-rollback")
        activate(10, ENTRY)
        use(10, "stable")
        activate(11, SOURCE)
        use(11, "stable-" + PLATFORM)
        activate(12, SOURCE)
        assert SOURCE not in self.active
        os.environ["AMATERASU_RELEASE_PROVIDER"] = SOURCE
        try:
            self.cli("modules", "check", feed=12, fail="unknown release provider")
        finally:
            del os.environ["AMATERASU_RELEASE_PROVIDER"]
        assert not json.loads(self.cli("modules", "check", feed=12))["changed"]
        trial.check("linked", None, 2, identity)
        self.verify()
        print("Verified provider removal, default feed and unchanged shell", flush=True)


if __name__ == "__main__":
    if WIN:
        with trial.native.private_install() as private:
            try:
                os.chdir(private)
                trial.main(FeedTrial())
            finally:
                os.chdir(HERE)
    else:
        trial.main(FeedTrial())
