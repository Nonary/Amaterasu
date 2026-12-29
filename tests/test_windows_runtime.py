"""Exercise the locked Windows ZIP path without requiring PE binaries or a Windows runner."""

from hashlib import sha256
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "packaging/windows"))
import runtime_imports as runtime


class WindowsRuntime(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.system = self.root / "System32"
        self.system.mkdir()
        (self.system / "kernel32.dll").touch()
        (self.root / "licenses").mkdir()
        self.lock = self.root / "review.sha256"
        self.names = ("media.dll", "one.dll", "two.dll", runtime.NOTICE)
        self.lock.write_text("".join(f"{sha256(n.encode()).hexdigest()}  {n}\n" for n in self.names))
        for name in self.names:
            (self.root / name).write_bytes(name.encode())
        self.files = {name: self.root / name for name in ("host.exe", "media.dll", "libexec/peer.exe")}
        self.edges = {
            "host.exe": ["media.dll", "kernel32.dll", "api-ms-win-core.dll"],
            "peer.exe": ["kernel32.dll"],
            "media.dll": ["one.dll"],
            "one.dll": ["two.dll"],
            "two.dll": ["one.dll"],
        }

    def verify(self):
        with patch.object(runtime, "imports", side_effect=lambda tool, path: self.edges[path.name]):
            return runtime.complete_runtime(self.files, self.root, self.lock, self.lock, self.system)

    def test_transitive_cycle_and_executable_search_scope(self):
        self.assertEqual(self.verify(), 5)
        self.assertEqual(set(self.files), {"host.exe", "media.dll", "libexec/peer.exe",
                                         "one.dll", "two.dll",
                                         runtime.NOTICE})

    def test_peer_cannot_borrow_host_dll(self):
        self.edges["peer.exe"] = ["one.dll"]
        with self.assertRaisesRegex(ValueError, "non-system DLL"):
            self.verify()

    def test_tamper(self):
        (self.root / "two.dll").write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "digest mismatch"):
            self.verify()

    def test_untrusted_local_dll(self):
        (self.root / "other.dll").touch()
        self.edges["one.dll"] = ["other.dll"]
        with self.assertRaisesRegex(ValueError, "unapproved runtime"):
            self.verify()

    def test_path_rejected_before_system_lookup(self):
        self.edges["one.dll"] = ["../System32/kernel32.dll"]
        with self.assertRaisesRegex(ValueError, "invalid import"):
            self.verify()

    def test_stale_review(self):
        self.edges["one.dll"] = ["kernel32.dll"]
        with self.assertRaisesRegex(ValueError, "unused runtime"):
            self.verify()

    def test_incomplete_review(self):
        old = self.lock.read_text()
        for text in (old + old, old.replace("one.dll", "ONE.DLL"), old.replace("one.dll", "../one.dll"),
                     old.replace("one.dll", "com1.dll"),
                     old.splitlines(keepends=True)[0]):
            with self.subTest(text=text), self.assertRaises(ValueError):
                self.lock.write_text(text)
                self.verify()

    def test_objdump_format_and_architecture(self):
        for fmt in ("pei-x86-64", "pei-i386", "unknown"):
            output = f"a: file format {fmt}\n\tDLL Name: KERNEL32.DLL\n\tDLL Name: SHARED-1.dll\n"
            with patch.object(runtime.subprocess, "check_output", return_value=output):
                if fmt == "pei-x86-64":
                    self.assertEqual(runtime.imports("objdump.exe", self.lock), ["kernel32.dll", "shared-1.dll"])
                else:
                    with self.assertRaisesRegex(ValueError, "expected x64"):
                        runtime.imports("objdump.exe", self.lock)


if __name__ == "__main__":
    unittest.main()
