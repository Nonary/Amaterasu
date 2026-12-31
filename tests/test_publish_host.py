"""The public feed must be complete before it becomes discoverable."""
import json
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch

publish = runpy.run_path(str(Path(__file__).resolve().parents[1] / "packaging/publish-host.py"))["publish"]
module = publish.__globals__


class HostPublication(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.package = Path(temp.name)
        seed = self.package / module["SEED"]
        (seed / "objects").mkdir(parents=True)
        self.digest = module["release"].digest
        payload = seed / "sample"
        payload.write_bytes(b"module")
        self.name = self.digest(payload)
        payload.rename(seed / "objects" / self.name)
        (seed / "objects" / "extra").write_text("never publish")
        entry = {"signed": json.dumps({"id": "host.entry", "sha256": self.name})}
        selection = {"modules": [entry], "sequence": 25}
        (seed / "release.json").write_text(json.dumps({"signed": json.dumps(selection)}))
        self.actions, self.assets = [], {}
        self.corrupt = False
        self.latest = "modules-stable"
        self.enterContext(patch.dict(module, gh=self.gh, verified_files=lambda *_: None))

    def gh(self, *args):
        if args[0] == "api":
            return self.latest
        if args[1:3] == ("edit", "modules-stable"):
            self.assertIn("--latest", args)
            self.latest = "modules-stable"
            self.actions.append("restore stable")
            return
        self.assertIn("host-v1-linux-x64", args)
        if args[1] == "view":
            return json.dumps({"isDraft": True, "assets": list(self.assets.values())})
        if args[1] == "upload":
            for path in args:
                if isinstance(path, Path):
                    self.actions.append(path.name)
                    digest = "invalid" if self.corrupt else self.digest(path)
                    self.assets[path.name] = {"name": path.name, "digest": "sha256:" + digest, "id": 1}
        else:
            self.actions.append(args[1])

    def test_publish_selection_last(self):
        publish("linux", self.package, initialize=True)
        self.assertEqual(self.actions, ["create", self.name, "release.json", "edit"])

    def test_initial_publication_does_not_displace_stable(self):
        self.latest = "host-v1-linux-x64"
        publish("linux", self.package, initialize=True)
        self.assertEqual(self.actions[-2:], ["edit", "restore stable"])

    def test_failed_digest_keeps_draft_hidden(self):
        self.corrupt = True
        with self.assertRaisesRegex(ValueError, "object upload mismatch"):
            publish("linux", self.package, initialize=True)
        self.assertEqual(self.actions, ["create", self.name])
