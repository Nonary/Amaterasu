"""Check private listener ACLs and the boot transaction without a live manager."""

import configparser
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

PACKAGE = Path(__file__).resolve().parents[1] / "packaging/linux"
SHARED = PACKAGE / "shared-pool"
CONTROL = "vibeshine2-core-control"
CAPTURE = "vibeshine2-virtual-capture"
GRANT = f"{CAPTURE}@.service.d/control-grant.conf"
POOL = "vibeshine-vkms.service"
VERIFY = shutil.which("systemd-analyze")


def read_unit(path):
    config = configparser.ConfigParser(interpolation=None)
    with path.open() as config_file:
        config.read_file(config_file)
    return config


class SharedPoolProfile(unittest.TestCase):
    def test_only_workers_depend_on_the_pool_and_private_grant(self):
        for unit, transport, socket in (
            (SHARED / f"{CONTROL}.socket", "ListenStream", "control"),
            (PACKAGE / f"{CAPTURE}.socket", "ListenSequentialPacket", "capture"),
        ):
            config = read_unit(unit)
            self.assertTrue(config.getboolean("Unit", "DefaultDependencies", fallback=True))
            self.assertEqual(config["Install"]["WantedBy"], "sockets.target")
            for key in ("After", "Requires", "Requisite", "Wants", "BindsTo", "Upholds"):
                self.assertNotIn(key, config["Unit"])
            self.assertEqual(config["Socket"][transport], f"/run/streaming-host-virtual-screen/{socket}.sock")
            self.assertTrue(config["Socket"].getboolean("Accept"))
            self.assertEqual(config["Socket"]["SocketUser"], "root")
            self.assertEqual(config["Socket"]["SocketMode"], "0600")
            self.assertEqual(config["Socket"]["DirectoryMode"], "0755")

        control = read_unit(SHARED / f"{CONTROL}@.service")
        capture = read_unit(SHARED / GRANT)
        for key in ("After", "Requires"):
            self.assertIn(POOL, control["Unit"][key].split())
            self.assertIn(POOL, capture["Unit"][key].split())
            self.assertIn(f"{CONTROL}.socket", capture["Unit"][key].split())
        self.assertIn(f"{CONTROL}.socket", capture["Unit"]["PartOf"].split())
        self.assertEqual(
            capture["Service"]["BindReadOnlyPaths"],
            "/run/streaming-host-virtual-screen/control.sock:/run/vibeshine/vkms-control.sock",
        )


@unittest.skipUnless(VERIFY, "systemd-analyze is unavailable")
class SharedPoolBootGraph(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.units = self.root / "etc/systemd/system"
        self.units.mkdir(parents=True)

        for name, contents in {
            "multi-user.target": f"[Unit]\nRequires=basic.target\nAfter=basic.target\nWants={POOL}\n",
            "basic.target": "[Unit]\nRequires=sockets.target\nAfter=sockets.target\n",
            "sockets.target": "[Unit]\n",
            "sysinit.target": "[Unit]\n",
            "shutdown.target": "[Unit]\n",
            POOL: "[Unit]\nWants=vibeshine-drm-setup.service\nAfter=vibeshine-drm-setup.service\n"
                  "[Service]\nType=oneshot\nExecStart=/usr/bin/true\n",
            "vibeshine-drm-setup.service": "[Service]\nType=oneshot\nExecStart=/usr/bin/true\n",
        }.items():
            (self.units / name).write_text(contents)

        for suffix in (".socket", "@.service"):
            shutil.copy2(SHARED / (CONTROL + suffix), self.units)
            shutil.copy2(PACKAGE / (CAPTURE + suffix), self.units)
        shutil.copytree((SHARED / GRANT).parent, (self.units / GRANT).parent)
        for name in (CONTROL, CAPTURE):
            listener = name + ".socket"
            wants = self.units / "sockets.target.wants"
            wants.mkdir(exist_ok=True)
            (wants / listener).symlink_to("../" + listener)

        # The verifier checks executable paths but never runs their contents.
        for path in (
            "usr/bin/true",
            "usr/libexec/vibeshine/vibeshine-vkms-peercred",
            "usr/local/libexec/vibeshine2/streaming-host-virtual-screen-capture",
        ):
            stub = self.root / path
            stub.parent.mkdir(parents=True, exist_ok=True)
            stub.write_text("#!/bin/false\n")
            stub.chmod(0o755)

    def verify(self, *units):
        env = {**os.environ, "LC_ALL": "C"}
        env.pop("SYSTEMD_UNIT_PATH", None)
        result = subprocess.run(
            [VERIFY, f"--root={self.root}", "--man=no", "verify", *units],
            capture_output=True, text=True, check=False, env=env, timeout=15,
        )
        return result, result.stdout + result.stderr

    def test_boot_with_both_listeners_enabled(self):
        result, report = self.verify("multi-user.target")
        self.assertEqual(result.returncode, 0, report)
        # verify can succeed after pruning a bad listener start job.
        self.assertNotIn("ordering cycle", report)

    def test_each_connection_can_be_ordered_after_pool_setup(self):
        result, report = self.verify(f"{CONTROL}@test.service", f"{CAPTURE}@test.service")
        self.assertEqual(result.returncode, 0, report)
        self.assertNotIn("ordering cycle", report)

    def test_historical_listener_dependencies_reproduce_boot_cycle(self):
        listener = self.units / f"{CONTROL}.socket"
        listener.write_text(listener.read_text().replace("[Unit]\n", f"[Unit]\nRequires={POOL}\nAfter={POOL}\n"))
        owner = self.units / f"{CAPTURE}.socket.d/owner.conf"
        owner.parent.mkdir()
        owner.write_text(f"[Unit]\nRequires={CONTROL}.socket\nAfter={CONTROL}.socket\n")

        _, report = self.verify("multi-user.target")
        self.assertIn("ordering cycle", report)
        self.assertIn(f"{CONTROL}.socket/start", report)


if __name__ == "__main__":
    unittest.main()
