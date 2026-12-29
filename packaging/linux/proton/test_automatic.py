"""Automatic uses a single limiter, independently of the game and renderer."""
from pathlib import Path
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import install_hook

with patch.object(sys, "path", [str(install_hook.HOOK_SOURCE.parent), *sys.path]):
    import vibeshine_limiter as hook

AUTO = dict(provider="mangohud", limit_millihz=116000, method="late", preset="custom",
            graph=False, automatic=True, color_mode="hdr", wayland_hdr_compatibility=True)


class Automatic(unittest.TestCase):
    def test_mangohud_only(self):
        changes = hook._edits(AUTO, {})
        self.assertEqual(changes["MANGOHUD_FPS_LIMIT"], "116")
        self.assertEqual(changes["MANGOHUD_CONFIG"], "read_cfg,no_display=0,fps_limit_method=late,fps_limit=116")
        self.assertFalse({"DXVK_FRAME_RATE", "VKD3D_FRAME_RATE", "DXVK_CONFIG"} & changes.keys())
        self.assertEqual(changes["PROTON_ENABLE_WAYLAND"], "1")

    def test_fractional_limit(self):
        changes = hook._edits(dict(AUTO, limit_millihz=59940, method="early"), {})
        self.assertIsNone(changes["MANGOHUD_FPS_LIMIT"])
        self.assertTrue(changes["MANGOHUD_CONFIG"].endswith("fps_limit_method=early,fps_limit=59.94"))

    def test_unusable_container_layer_falls_back_to_proton_and_keeps_hdr(self):
        for error in (None, OSError):
            env = {"SteamAppId": "427"}
            with patch.object(hook, "_request_policy", return_value=AUTO), \
                    patch.object(hook.Path, "is_dir", return_value=True), \
                    patch.object(hook, "_container_overlay", side_effect=error, return_value={}):
                self.assertTrue(hook.apply(dict(g_session=SimpleNamespace(env=env))))
            self.assertEqual(env["DXVK_FRAME_RATE"], "116")
            self.assertEqual(env["VKD3D_FRAME_RATE"], "116")
            self.assertNotIn("MANGOHUD", env)
            self.assertEqual(env["DXVK_HDR"], "1")

    def test_installer_copies_sdk_hook(self):
        with tempfile.TemporaryDirectory() as tmp:
            tool = Path(tmp)
            (tool / "proton").touch()
            (tool / "user_settings.sample.py").touch()
            subprocess.run([sys.executable, install_hook.__file__, tool], check=True)
            self.assertEqual((tool / install_hook._HELPER).read_bytes(), Path(hook.__file__).read_bytes())

    def test_preserves_custom_helper(self):
        with tempfile.TemporaryDirectory() as tmp:
            tool = Path(tmp)
            dest = tool / install_hook._HELPER
            dest.write_bytes(b"# customized")
            with self.assertRaises(ValueError):
                install_hook._install_helper(tool, b"# replacement")
            self.assertEqual(dest.read_bytes(), b"# customized")
