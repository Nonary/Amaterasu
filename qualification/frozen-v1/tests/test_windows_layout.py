"""Exercise Windows generation path checks without starting the host."""

import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "packaging/modules/tests"))
import windows_layout as layout

PROFILE = r"\Device\HarddiskVolume3\Users\Trial"
SHORT = PROFILE + r"\ama-12345678\package"
OLD = PROFILE + r"\AppData\Local\Temp\amaterasu-native-12345678\package"


def release(path, name):
    path.parent.mkdir(parents=True, exist_ok=True)
    item = {"signed": json.dumps({"kind": "native", "file": name})}
    path.write_text(json.dumps({"signed": json.dumps({"modules": [item]})}))
    return path


class ImagePaths(unittest.TestCase):
    def setUp(self):
        self.work = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.seed = self.work / "signed/vibeshine-core/release.json"

    def test_both_crash_layouts(self):
        for name in (
            "streaming_host_windows_capture.dll",
            "streaming_host_encode_pyrowave.dll",
        ):
            with self.subTest(name=name):
                release(self.seed, name)
                with self.assertRaisesRegex(ValueError, "280 UTF-16 units"):
                    layout.image_budget(OLD, [self.seed])
                self.assertEqual(layout.image_budget(SHORT, [self.seed]), 248)

    def test_budget_includes_offers_and_counts_utf16_units(self):
        offers = self.work / "offers"
        release(self.seed, "entry.dll")
        release(offers / "2/release.json", "x" * 37 + ".dll")
        with patch.object(layout, "nt_directory", return_value=SHORT):
            self.assertEqual(layout.check_install(self.work, offers), 255)
        non_bmp = SHORT.replace("Trial", "Tri\U0001f600l")
        with patch.object(layout, "nt_directory", return_value=non_bmp):
            with self.assertRaisesRegex(ValueError, "256 UTF-16 units"):
                layout.check_install(self.work, offers)
