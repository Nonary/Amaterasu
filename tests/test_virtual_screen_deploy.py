"""Test upgrades without changing the running system manager."""
import importlib.util
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("installer", ROOT / "packaging/linux/install-virtual-screen.py")
installer = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(installer)


class VirtualScreenDeploy(unittest.TestCase):
    def setUp(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.units = root / "etc"
        self.helpers = root / "helpers"
        self.helpers.mkdir()
        self.units.mkdir()
        self.capture = installer.CAPTURE + ".socket"
        self.control = installer.CONTROL + ".socket"
        self.calls = []
        self.busy = False
        self.enterContext(patch.multiple(installer, SYSTEM=self.units, LIB=root / "lib",
                                         systemctl=self.systemctl))
        self.enterContext(patch.object(installer.pwd, "getpwuid", return_value=type("User", (), {"pw_uid": 1000})))
        self.verify = self.enterContext(patch.object(installer, "verify"))
        for name in (installer.BROKER, "vibeshine-vkms-peercred", "vibeshine-vkms"):
            helper = self.helpers / name
            helper.write_bytes(os.fsencode(installer.RUN / "capture.sock") + installer.EPOCH)
            helper.chmod(0o755)
        # Exercise real file replacement in a temporary tree. The production
        # preflight only accepts root-owned system directories and files.
        self.enterContext(patch.object(installer, "changes", self.changes))
        self.control_path = self.units / self.control
        self.control_path.write_bytes(b"[Socket]\nSocketUser=1000\nListenStream=/run/vibeshine-virtual-screen/control.sock\n")
        self.owner = self.units / (self.capture + ".d/owner.conf")
        self.owner.parent.mkdir()
        self.owner.write_bytes(b"[Socket]\n# retained\nSocketUser=1000\n")

    @staticmethod
    def changes(files):
        changed = {}
        for path, (data, mode) in files.items():
            if not path.exists():
                changed[path] = None
            elif path.read_bytes() != data:
                changed[path] = (path.read_bytes(), mode)
        return changed

    def systemctl(self, action, *args):
        if action == "show":
            unit, _, key, _ = args
            return {"LoadState": "loaded", "SocketUser": "1000", "ActiveState": "active",
                    "UnitFileState": "enabled", "DropInPaths": str(self.owner) if unit == self.capture else "",
                    "NConnections": str(int(self.busy))}[key]
        self.calls.append((action, *args))

    def test_migration_and_live_noop(self):
        installer.deploy(self.helpers, 1000, True)
        self.assertEqual(self.calls, [("stop", self.capture, self.control), ("daemon-reload",),
                                      ("start", self.control, self.capture)])
        self.assertIn(str(installer.RUN / "control.sock"), self.control_path.read_text())
        self.assertIn("SocketUser=1000", (self.units / (self.control + ".d/owner.conf")).read_text())
        self.assertIn("# retained", self.owner.read_text())
        self.assertIn(str(installer.RUN / "control.sock"), (self.units / installer.GRANT).read_text())
        self.assertIn(str(installer.RUN), (self.units / (installer.CAPTURE + "@.service")).read_text())
        self.calls.clear()
        self.busy = True
        installer.deploy(self.helpers, 1000, True)
        self.assertFalse(self.calls)
        self.assertEqual(self.verify.call_count, 2)

    def test_check_or_busy_never_modifies_live_units(self):
        old = self.control_path.read_bytes()
        with self.assertRaisesRegex(RuntimeError, "deployment required"):
            installer.deploy(self.helpers, 1000, True, check=True)
        self.busy = True
        with self.assertRaisesRegex(RuntimeError, "busy"):
            installer.deploy(self.helpers, 1000, True)
        self.assertFalse(self.calls)
        self.assertEqual(self.control_path.read_bytes(), old)

    def test_reload_without_rebind_is_repaired(self):
        installer.deploy(self.helpers, 1000, True)
        self.calls.clear()
        self.verify.side_effect = [FileNotFoundError(), None]
        installer.deploy(self.helpers, 1000, True)
        self.assertEqual(self.calls[0], ("stop", self.capture, self.control))
        self.assertEqual(self.calls[-1], ("start", self.control, self.capture))

    def test_rolls_back_on_worker_verification_failure(self):
        old = self.control_path.read_bytes()
        self.verify.side_effect = RuntimeError("stale worker")
        with patch.object(installer.subprocess, "run"), self.assertRaisesRegex(RuntimeError, "stale worker"):
            installer.deploy(self.helpers, 1000, True)
        self.assertEqual(self.control_path.read_bytes(), old)
        self.assertFalse((self.units / installer.GRANT).exists())
        self.assertFalse((installer.LIB / installer.BROKER).exists())
        self.assertEqual(self.calls[-2:], [("daemon-reload",), ("start", self.capture, self.control)])

    def test_standalone_does_not_install_shared_control(self):
        self.control_path.unlink()
        installer.deploy(self.helpers, 1000, False)
        self.assertFalse((self.units / installer.GRANT).exists())
        self.assertFalse(self.control_path.exists())
        self.assertEqual(self.calls, [("stop", self.capture), ("daemon-reload",), ("start", self.capture)])

    def test_old_helper_fails_before_stopping_listeners(self):
        (self.helpers / "vibeshine-vkms-peercred").write_bytes(b"user.vibeshine_capture_epoch")
        with self.assertRaisesRegex(RuntimeError, "lease protocol"):
            installer.deploy(self.helpers, 1000, True)
        self.assertFalse(self.calls)

    def test_matches_sdk_consumers(self):
        host = ROOT / "sdk/modules/host"
        if not host.is_dir():
            self.skipTest("SDK submodule not checked out")
        for path, contract in (
            ("virtual-screen/src/broker/pool.rs", installer.EPOCH.decode()),
            ("virtual-screen/src/broker/grants.rs", str(installer.RUN / "capture.sock")),
            ("display-engine/src/linux/pool.rs", str(installer.RUN / "control.sock")),
        ):
            self.assertIn(f'"{contract}"', (host / path).read_text())
        self.assertIn(installer.EPOCH, (installer.HERE / "vkms-capture-epoch.patch").read_bytes())
