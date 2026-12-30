"""Offline regressions for automated shell checks and pinned release inputs."""

import io
import json
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
REPO = ROOT.parents[1]
sys.path[:0] = [
    str(REPO / "scripts"),
    str(ROOT / "scripts"),
    str(ROOT / "packaging/modules/tests"),
]
import qualify
import release_candidate as candidate

HEAD = "a" * 40


class RulesTests(unittest.TestCase):
    def test_automated_checks_without_pr_or_comment(self):
        config = json.loads((REPO / ".github/shell-ruleset.json").read_bytes())
        self.assertEqual(config["enforcement"], "active")
        self.assertEqual(config["bypass_actors"], [])
        self.assertEqual(config["conditions"]["ref_name"]["include"], ["~DEFAULT_BRANCH"])
        rules = config["rules"]
        self.assertNotIn("pull_request", [rule["type"] for rule in rules])
        (required,) = [r["parameters"] for r in rules if r["type"] == "required_status_checks"]
        self.assertEqual(
            {(c["context"], c["integration_id"]) for c in required["required_status_checks"]},
            {("signed-installation", 15368), ("windows-shell", 15368)},
        )
        self.assertFalse((REPO / ".github/workflows/shell-approval.yml").exists())


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.meta = {
            "revision": HEAD,
            "platform": "linux",
            "changed": ["host.pairing-policy"],
            "pairing_limit": 3,
        }
        self.archive = self.root / "input.tgz"
        self.output = self.root / "feeds"

    def pack(self, platform="linux", extra=None):
        graph = {"signed": json.dumps({"platform": "x86_64-" + platform})}
        with tarfile.open(self.archive, "w:gz") as bundle:
            for name, data in [
                ("candidate.json", self.meta),
                ("candidate/release.json", graph),
            ]:
                payload = json.dumps(data).encode()
                item = tarfile.TarInfo(name)
                item.size = len(payload)
                bundle.addfile(item, io.BytesIO(payload))
            if extra:
                bundle.addfile(extra)
        return candidate.sha(self.archive)

    def unpack(self, pin):
        candidate.unpack(self.archive, pin, HEAD, "linux", self.output)

    def test_accept_transport_for_shell_verification(self):
        self.unpack(self.pack())
        self.assertTrue((self.output / "candidate/release.json").is_file())

    def test_wrong_pin(self):
        self.pack()
        with self.assertRaisesRegex(ValueError, "digest"):
            self.unpack("0" * 64)

    def test_reject_stale_or_ambiguous_metadata(self):
        for delta in (
            {"revision": "b" * 40},
            {"platform": "windows"},
            {"changed": []},
            {"changed": ["a", "a"]},
            {"pairing_limit": True},
            {"pairing_limit": 9},
            {"pairing_limit": None},
        ):
            with self.subTest(delta=delta), patch.dict(self.meta, delta):
                self.output = self.root / str(len(list(self.root.iterdir())))
                with self.assertRaises(ValueError):
                    self.unpack(self.pack())

    def test_wrong_offer_platform(self):
        with self.assertRaisesRegex(ValueError, "signed platform"):
            self.unpack(self.pack("windows"))

    def test_no_substitution_or_second_offer(self):
        link = tarfile.TarInfo("candidate/objects/" + "b" * 64)
        link.type = tarfile.SYMTYPE
        link.linkname = "../../package/vibeshine-core"
        for item in (
            link,
            tarfile.TarInfo("../package/vibeshine-core"),
            tarfile.TarInfo("candidate/release.json"),
        ):
            with self.subTest(item=item.name):
                self.output = self.root / str(len(list(self.root.iterdir())))
                with self.assertRaisesRegex(ValueError, "archive member"):
                    self.unpack(self.pack(extra=item))

    def test_candidate_must_activate_and_restore_the_same_installation(self):
        installed = {"vibeshine-core": "original"}
        log = self.root / "proof.log"
        events = [{"kind": "frozen", "files": installed, "graph": "old"}]
        for label, graph in (
            ("baseline", "old"),
            ("candidate", "new"),
            ("rollback", "old"),
        ):
            if label == "candidate":
                events.append(
                    {"kind": "stage", "changed": self.meta["changed"], "pending": "new"}
                )
            if label == "rollback":
                events.append({"kind": "rollback"})
            events.extend(
                [
                    {"kind": "started", "identity": ["host"]},
                    {"kind": "titles", "label": label},
                    {"kind": "pair_closed", "label": label},
                    {
                        "kind": "release-trial",
                        "label": label,
                        "graph": graph,
                        "offer": "offer",
                    },
                ]
            )
        events.append(
            {
                "kind": "success",
                "immutable": 1,
                "shell": "original",
                "variant": "standard",
                "scenario": "candidate",
            }
        )

        def verify(rows):
            log.write_text("\n".join(map(json.dumps, rows)))
            return qualify.evidence(log, "standard", "candidate", installed)

        self.assertEqual(verify(events)["offer"], "offer")
        for kind in ("rollback", "pair_closed", "started", "titles", "stage"):
            with self.subTest(kind=kind), self.assertRaises(ValueError):
                verify([item for item in events if item["kind"] != kind])
        with patch.dict(events[-2], graph="new"), self.assertRaises(ValueError):
            verify(events)

    def test_original_program_independent_of_reference(self):
        for platform, expected in candidate.ORIGINAL.items():
            fixture = self.root / platform
            package = fixture / "package"
            package.mkdir(parents=True)
            for name, digest in expected.items():
                self.assertRegex(digest, "^[0-9a-f]{64}$")
                (package / name).write_bytes(name.encode())
            with self.assertRaisesRegex(ValueError, "original shell"):
                candidate.check_original(fixture, platform)
            fake = {p.name: candidate.sha(p) for p in package.iterdir()}
            with patch.dict(candidate.ORIGINAL, {platform: fake}):
                candidate.check_original(fixture, platform)
                (package / "extra").write_bytes(b"new")
                with self.assertRaisesRegex(ValueError, "extra"):
                    candidate.check_original(fixture, platform)


class AttestationTests(unittest.TestCase):
    def test_newest_status_for_each_platform_must_be_trusted_and_bound(self):
        import release_status

        rows = [
            {
                "url": "https://api.github.com/repos/Nonary/Amaterasu/statuses/" + HEAD,
                "context": "shell/replay-" + platform,
                "state": "success",
                "creator": {"login": "Nonary"},
                "description": "sha256=" + "1" * 64,
            }
            for platform in ("linux", "windows")
        ]
        check = release_status.verify
        self.assertEqual(set(check(rows, HEAD, {"nonary"})), {"linux", "windows"})
        for items, commit, reviewers in (
            (rows[1:], HEAD, {"nonary"}),
            (rows, "e" * 40, {"nonary"}),
            (rows, HEAD, {"unknown"}),
            ([dict(rows[0], state="pending"), *rows], HEAD, {"nonary"}),
            ([dict(rows[0], description="passed"), *rows], HEAD, {"nonary"}),
        ):
            with self.assertRaises(ValueError):
                check(items, commit, reviewers)
