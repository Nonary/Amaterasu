"""Exercise signed distribution assembly with ephemeral keys, without a release host."""
import json
from pathlib import Path
import runpy
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "packaging"))
import frozen
from frozen import release


class FrozenPackage(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.base = self.root / "base"
        self.output = self.root / "release"
        self.seed = self.base / frozen.SEED
        self.keys = {role: [release.Ed25519PrivateKey.generate()]
                     for role in ("root", "release", "console", "native", "pairing")}
        self.seed.mkdir(parents=True)
        self.launcher = self.base / frozen.LAUNCHERS["linux"]
        self.launcher.write_bytes(b"unchanging test launcher")
        self.launcher.chmod(0o755)
        release.save(self.seed / "root.json", release.root("amaterasu.host", 1, self.keys))
        pins = {"linux": release.digest(self.launcher), "root": release.digest(self.seed / "root.json")}
        self.enterContext(patch.object(frozen, "production_pins", return_value=pins))
        # Test inputs are inert. Only replace the object-file parser. Keep
        # digest validation, mixed linkage, trust checks and endorsements.
        self.enterContext(patch.object(release.linkage, "elf",
                                      return_value=({"amaterasu_start_v1"}, {})))
        self.image = self.root / "image"
        self.image.mkdir()
        self.graph = {"link": "a" * 64, "files": {}}
        definitions = {}
        for name in ("host.entry", "host.core", "host.runtime", "host.updates", "host.plugins",
                     "host.audio", "host.input-devices", "host.encode"):
            path = self.image / (name + ".so")
            path.write_bytes(name.encode())
            opts = dict(link=self.graph["link"], provides=[release.export("native")], requires=[])
            if name == "host.entry":
                opts.update(kind="entry", ready_on="serve")
            self.graph["files"][path.name] = dict(id=name, dependencies=[])
            definitions[name] = path, opts
        (self.image / "graph.json").write_text(json.dumps(self.graph))
        for name, role, contract in [("host.ui", "console", "web-console"),
                                     ("host.pairing-policy", "pairing", "pairing-capacity")]:
            path = self.root / name
            path.write_bytes(name.encode())
            definitions[name] = (path, dict(kind="data", grants=[], publisher=role,
                                            provides=[release.export(contract)]))
        release.baseline(self.seed, "amaterasu.host", "x86_64-linux", definitions, self.keys)

    def compose(self, *roles, **kwargs):
        return frozen.compose(self.base, "linux", self.output, 2,
                              {role: self.keys[role] for role in (*roles, "release")}, **kwargs)

    def assert_delta(self, name):
        updated = self.output / "linux"
        frozen.verified_files(updated, "linux")
        self.assertEqual((updated / self.launcher.name).read_bytes(), self.launcher.read_bytes())
        offer = self.output / "offer"
        self.assertEqual((offer / "release.json").read_bytes(),
                         (updated / frozen.SEED / "release.json").read_bytes())
        _, initial = release.read_release(self.seed / "release.json")
        _, final = release.read_release(offer / "release.json")
        self.assertEqual([k for k in initial if initial[k] != final[k]], [name])
        digest = json.loads(final[name]["signed"])["sha256"]
        self.assertEqual({p.name for p in (offer / "objects").iterdir()}, {digest})

    def test_data_only_keeps_every_native_endorsement(self):
        policy = self.root / "policy.json"
        policy.write_text('{"version":1,"pending":2}')
        self.assertEqual(self.compose("pairing", policy=policy), ["host.pairing-policy"])
        self.assert_delta("host.pairing-policy")

    def test_renewal_changes_only_envelope_with_no_payload(self):
        before, _ = release.read_release(self.seed / "release.json")
        with patch.object(release.time, "time", return_value=before["expires"] - 3600):
            self.assertEqual(self.compose(renew=True), [])
        offer = self.output / "offer"
        self.assertEqual(list(offer.iterdir()), [offer / "release.json"])
        after, _ = release.read_release(offer / "release.json")
        self.assertGreater(after["expires"], before["expires"])
        self.assertEqual(after, dict(before, sequence=2, expires=after["expires"]))
        package = self.output / "linux"
        self.assertEqual((package / frozen.SEED / "release.json").read_bytes(),
                         (offer / "release.json").read_bytes())
        original = frozen.verified_files(self.base, "linux")
        renewed = frozen.verified_files(package, "linux")
        self.assertEqual(original.keys(), renewed.keys())
        for name, path in original.items():
            if path.name != "release.json":
                self.assertEqual(path.read_bytes(), renewed[name].read_bytes())

    def test_renewal_requires_current_seed_and_only_release_keys(self):
        with self.assertRaisesRegex(ValueError, "only the release authority"):
            self.compose("native", renew=True)
        with self.assertRaisesRegex(ValueError, "no changes"):
            self.compose(renew=True, image=self.image)
        before, _ = release.read_release(self.seed / "release.json")
        with patch.object(release.time, "time", return_value=before["expires"]):
            with self.assertRaisesRegex(ValueError, "expired"):
                self.compose(renew=True)
        self.keys["release"] = self.keys["native"]
        with self.assertRaisesRegex(ValueError, "endorsements"):
            self.compose(renew=True)
        self.assertFalse(self.output.exists())

    def test_compatible_single_native_replacement_ignores_other_build_changes(self):
        for name in ("host.entry", "host.core"):
            (self.image / (name + ".so")).write_bytes(b"changed " + name.encode())
        self.assertEqual(self.compose("native", image=self.image, only=["host.entry"]), ["host.entry"])
        self.assert_delta("host.entry")

    def test_reject_incomplete_and_incompatible_builds(self):
        with self.assertRaisesRegex(ValueError, "no module changes"):
            self.compose("native", image=self.image)
        self.graph["link"] = "b" * 64
        del self.graph["files"]["host.runtime.so"]
        (self.image / "graph.json").write_text(json.dumps(self.graph))
        with self.assertRaisesRegex(ValueError, "build identifier"):
            self.compose("native", image=self.image, only=["host.core"])
        with self.assertRaisesRegex(ValueError, "omitted"):
            self.compose("native", image=self.image)
        self.assertFalse(self.output.exists())

    def test_reject_substitution_rollback_and_untrusted_publisher(self):
        with self.assertRaisesRegex(ValueError, "sequence"):
            frozen.compose(self.base, "linux", self.output, 1, self.keys)
        self.keys["pairing"] = self.keys["native"]
        with self.assertRaisesRegex(ValueError, "endorsements"):
            self.compose("pairing", policy=ROOT / "updates/host.pairing-policy.json")
        self.assertFalse(self.output.exists())
        obj = next((self.seed / "objects").iterdir())
        obj.write_bytes(b"modified")
        with self.assertRaisesRegex(ValueError, "invalid object"):
            frozen.verified_files(self.base, "linux")
        self.launcher.write_bytes(b"linked host")
        with self.assertRaisesRegex(ValueError, "launcher"):
            frozen.verified_files(self.base, "linux")

    def test_display_provider_must_match_packaged_socket(self):
        signed = {"host.virtual-screen": {"signed": json.dumps({"sha256": "test-provider"})}}
        obj = self.seed / "objects/test-provider"
        with patch.object(release, "read_release", return_value=({}, signed)):
            obj.write_bytes(b"/run/vibeshine-virtual-screen/capture.sock")
            with self.assertRaisesRegex(ValueError, "host.virtual-screen"):
                frozen.verify_linux_sockets(self.base)
            obj.write_bytes(b"/run/streaming-host-virtual-screen/capture.sock")
            frozen.verify_linux_sockets(self.base)

    def test_isolated_linux_service_layout(self):
        stage = runpy.run_path(str(ROOT / "packaging/linux/package.py"))["stage"]
        (self.base / "key.pem").write_bytes(b"never packaged")
        with self.assertRaisesRegex(ValueError, "missing executable"):
            stage(self.base, self.root, self.output)
        self.assertFalse(self.output.exists())
        for name in ("streaming-host-launch", "vibeshine-module-state",
                     "streaming-host-virtual-screen-capture", "vibeshine-vkms", "vibeshine-vkms-peercred"):
            helper = self.root / name
            helper.write_bytes(b"helper")
            helper.chmod(0o755)
        (self.root / "libvirtualdisplay.LICENSE").write_text("test notice")
        stage(self.base, self.root, self.output)
        package = self.output / "usr/local/libexec/vibeshine2/frozen"
        frozen.verified_files(package, "linux")
        self.assertFalse((package / "key.pem").exists())
        service = (self.output / "etc/systemd/user/vibeshine2-core.service").read_text()
        self.assertIn("/frozen/vibeshine-core serve", service)
        self.assertIn("StateDirectoryMode=0700", service)
        self.assertIn("UMask=0077", service)
        tool = package.parent / "approve-stream-priority"
        self.assertEqual(tool.stat().st_mode & 0o777, 0o755)
        self.assertTrue(tool.read_bytes().startswith(b"#!/usr/bin/python3 -I\n"))
        self.assertFalse((self.output / "etc/streaming-host/priority-v1.json").exists())
        for suffix in ["vibeshine2-virtual-capture.socket", "shared-pool/vibeshine2-core-control.socket"]:
            listener = (self.output / "virtual-screen" / suffix).read_text().splitlines()
            for setting in ["SocketUser=root", "SocketMode=0600", "DirectoryMode=0755",
                            "RemoveOnStop=yes", "Accept=yes"]:
                self.assertIn(setting, listener)
        self.assertNotIn("STREAMING_WEB_DIR", service)
        greeter = (self.output / "etc/systemd/user/vibeshine2-greeter.service").read_text()
        self.assertIn("Conflicts=vibeshine2-core.service", greeter)
        self.assertIn("greeter.py watch", greeter)
        self.assertIn("CLIENT_SHA256", greeter)
        self.assertTrue((package.parent / "greeter.py").is_file())
        self.assertTrue((package.parent / "amaterasu-lightdm").stat().st_mode & 0o111)
        self.assertTrue((package.parent / "amaterasu-portable").stat().st_mode & 0o111)
        display = self.output / "virtual-screen"
        installer = runpy.run_path(str(display / "install-virtual-screen.py"))
        for name in (installer["GRANT"], installer["MANAGED"], "vibeshine2-core-control.socket",
                     "vibeshine2-core-control@.service"):
            self.assertTrue((display / "shared-pool" / name).is_file())
        self.assertTrue((display / "vibeshine2-virtual-capture.socket").is_file())
        self.assertTrue((display / "helpers" / installer["BROKER"]).is_file())
        self.assertFalse((self.output / "etc/systemd/system/vibeshine2-virtual-capture.socket").exists())


if __name__ == "__main__":
    unittest.main()
