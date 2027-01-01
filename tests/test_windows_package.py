"""Exercise the Windows package layout without a Windows build or a live web/dist."""

from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[1]
WINDOWS = Path("packaging/windows")
CRATES = Path("sdk/host-runtime/crates")
SEAT = CRATES / "multiuser/windows"


class WindowsPackage(unittest.TestCase):
    def test_launchers_and_sdk_helpers(self):
        sources = {
            "Amaterasu-Worker.ps1": CRATES / "core/src/moonlight/library/windows/process/worker.ps1",
            "docs/multiuser.md": Path("crates/multiuser/README.md"),
            "docs/NOTICES.txt": CRATES / "multiuser/NOTICES.txt",
            "SessionXInput/README.md": CRATES / "multiuser/session-xinput/README.md",
        }
        for name in ("Amaterasu.cmd", "README.txt", "Start-Multiuser.ps1", "Set-MultiseatAccount.ps1",
                     "Start-ProfileGame.ps1", "OwnerRecovery.ps1", "Install-DisplayService.ps1"):
            sources[name] = WINDOWS / name
        for name in ("ChildDesktop.cs", "ManagedSeatController.cs", "ManagedSeatController.ps1"):
            sources[name] = SEAT / name
        for name in ("LICENSE", "README.md", "build.cmd", "check.cpp", "seat_display.cpp", "seat_display.def"):
            sources[f"ManagedDisplay/{name}"] = SEAT / "ManagedDisplay" / name
        for name in ("web-console.md", "module-state.md", "encode.md", "apollo-compatibility.md", "package-updates.md"):
            sources[f"docs/{name}"] = Path("docs") / name

        built = {
            "addons/AmaterasuSeat.addon64": "release/examples/seat_pacing.dll",
            "ManagedDisplay/SunshineSeatDisplay.dll": "display/SunshineSeatDisplay.dll",
        }
        for name in ("amaterasu-seat.exe", "streaming-host-display.exe",
                     "streaming-host-remote-hdr.exe"):
            built[name] = f"release/{name}"
        for name in ("licenses/FFmpeg-LICENSE.txt", "licenses/FFmpeg-README.txt",
                     "licenses/Opus-COPYING.txt"):
            built[name] = f"runtime/{name}"
        for name in ("xinput1_1.dll", "xinput1_2.dll", "xinput1_3.dll", "xinput1_4.dll", "xinput9_1_0.dll", "LICENSE"):
            built[f"SessionXInput/{name}"] = f"xinput/{name}"

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for relative in [WINDOWS / "package.py", *sources.values()]:
                (root / relative).parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(ROOT / relative, root / relative)
            # Only exercise the layout here. test_frozen_package.py checks the
            # real packager against independently signed selections and failures.
            signed = ["vibeshine-core.exe", "signed/vibeshine-core/root.json",
                      "signed/vibeshine-core/release.json", "signed/vibeshine-core/objects/" + "a" * 64]
            (root / "packaging/frozen.py").write_text(
                "def verified_files(package, platform):\n"
                "    assert platform == 'windows' and package.is_dir()\n"
                f"    return {{name: package / name for name in {signed!r}}}\n"
            )
            built.update({name: "signed host/" + name for name in signed})
            for relative in built.values():
                (root / relative).parent.mkdir(parents=True, exist_ok=True)
                (root / relative).write_bytes(relative.encode())

            subprocess.run([
                sys.executable, "packaging/windows/package.py", "signed host", "--helpers", "release",
                "runtime", "host.zip", "--remote-display", "display/SunshineSeatDisplay.dll",
                "--session-xinput", "xinput",
            ], cwd=root, check=True)
            with ZipFile(root / "host.zip") as archive:
                prefix = "Amaterasu-Windows-x64/"
                expected = sources | built
                self.assertCountEqual(archive.namelist(), [prefix + name for name in expected])
                for name, relative in expected.items():
                    with self.subTest(file=name):
                        self.assertEqual(archive.read(prefix + name), (root / relative).read_bytes())
                self.assertIn(b"vibeshine-core.exe", archive.read(prefix + "Amaterasu.cmd"))
                self.assertNotIn(b"STREAMING_WEB_DIR", archive.read(prefix + "Amaterasu.cmd"))
                self.assertIn(b"amaterasu-seat.exe", archive.read(prefix + "Start-Multiuser.ps1"))

            helpers = ("libexec/streaming-peer-worker.exe", "vibeshine-module-state.exe")
            for identifier, name in enumerate(helpers):
                (root / f"built {identifier}.exe").write_bytes(name.encode("ascii"))
            base = [sys.executable, "packaging/windows/package.py",
                    "signed host", "--helpers", "release", "runtime", "with peers.zip"]
            missing = subprocess.run(base + ["--peer-worker", "wrong.exe"], cwd=root,
                                     stderr=subprocess.PIPE, check=False)
            self.assertNotEqual(missing.returncode, 0)
            self.assertIn(b"missing package input", missing.stderr)
            self.assertFalse((root / "with peers.zip").exists())
            subprocess.run(base + ["--peer-worker", "built 0.exe", "--module-state", "built 1.exe"],
                           cwd=root, check=True)
            with ZipFile(root / "with peers.zip") as archive:
                for name in helpers:
                    self.assertEqual(archive.read(prefix + name), name.encode("ascii"))


if __name__ == "__main__":
    unittest.main()
