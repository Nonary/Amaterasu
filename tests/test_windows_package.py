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
                     "Start-ProfileGame.ps1", "Install-DisplayService.ps1"):
            sources[name] = WINDOWS / name
        for name in ("ChildDesktop.cs", "ManagedSeatController.cs", "ManagedSeatController.ps1"):
            sources[name] = SEAT / name
        for name in ("LICENSE", "README.md", "build.cmd", "check.cpp", "seat_display.cpp", "seat_display.def"):
            sources[f"ManagedDisplay/{name}"] = SEAT / "ManagedDisplay" / name
        for name in ("web-console.md", "module-state.md", "encode.md", "apollo-compatibility.md"):
            sources[f"docs/{name}"] = Path("docs") / name

        built = {
            "web/index.html": "web/dist/index.html",
            "addons/AmaterasuSeat.addon64": "release/examples/seat_pacing.dll",
            "ManagedDisplay/SunshineSeatDisplay.dll": "display/SunshineSeatDisplay.dll",
        }
        for name in ("vibeshine-core.exe", "amaterasu-seat.exe", "streaming-host-display.exe",
                     "streaming-host-remote-hdr.exe"):
            built[name] = f"release/{name}"
        for name in ("avcodec-63.dll", "avutil-61.dll", "swresample-7.dll", "swscale-10.dll",
                     "libopus-0.dll", "licenses/FFmpeg-LICENSE.txt", "licenses/FFmpeg-README.txt",
                     "licenses/Opus-COPYING.txt"):
            built[name] = f"runtime/{name}"
        for name in ("xinput1_1.dll", "xinput1_2.dll", "xinput1_3.dll", "xinput1_4.dll", "xinput9_1_0.dll", "LICENSE"):
            built[f"SessionXInput/{name}"] = f"xinput/{name}"

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for relative in [WINDOWS / "package.py", *sources.values()]:
                (root / relative).parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(ROOT / relative, root / relative)
            for relative in built.values():
                (root / relative).parent.mkdir(parents=True, exist_ok=True)
                (root / relative).write_bytes(relative.encode())

            subprocess.run([
                sys.executable, "packaging/windows/package.py", "release/vibeshine-core.exe",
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
                self.assertIn(b"amaterasu-seat.exe", archive.read(prefix + "Start-Multiuser.ps1"))

            helpers = ("libexec/streaming-peer-worker.exe", "vibeshine-module-state.exe")
            for identifier, name in enumerate(helpers):
                (root / f"built {identifier}.exe").write_bytes(name.encode("ascii"))
            base = [sys.executable, "packaging/windows/package.py",
                    "release/vibeshine-core.exe", "runtime", "with peers.zip"]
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
