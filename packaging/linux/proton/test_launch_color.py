"""Application-scoped launch defaults and compatibility with older Core replies."""
import sys
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import install_hook

with patch.object(sys, "path", [str(install_hook.HOOK_SOURCE.parent), *sys.path]):
    import vibeshine_limiter as hook


HDR = {"PROTON_ENABLE_HDR": "1", "DXVK_HDR": "1"}
WAYLAND = {"ENABLE_HDR_WSI": "1", "PROTON_ENABLE_WAYLAND": "1"}
LIMIT = dict(provider="mangohud-proton", limit_millihz=116000, method="late",
             preset="custom", graph=False)


def color(mode="hdr", native=True):
    return dict(provider="none", color_mode=mode, wayland_hdr_compatibility=native)


class LaunchColor(unittest.TestCase):
    def test_mode_matrix(self):
        for mode in ("sdr", "sdr10"):
            self.assertEqual(hook._edits(color(mode, False), {}), dict.fromkeys(HDR, "0"))
        self.assertEqual(hook._edits(color(native=False), {}), HDR)
        self.assertEqual(hook._edits(color(), {}), HDR | WAYLAND)
        for invalid in (color("sdr10"), color("sdr"), color("unknown", False), color(native=1)):
            with self.assertRaises(ValueError):
                hook._edits(invalid, {})

    def test_legacy_and_combined_launch(self):
        legacy = hook._edits(LIMIT, {})
        self.assertEqual(legacy["DXVK_FRAME_RATE"], "116")
        self.assertEqual(legacy["VKD3D_FRAME_RATE"], "116")
        self.assertTrue(legacy["MANGOHUD_CONFIG"].endswith("fps_limit=0"))
        self.assertFalse(legacy.keys() & (HDR | WAYLAND).keys())
        self.assertEqual(hook._edits(color() | LIMIT, {}), legacy | HDR | WAYLAND)

    def test_explicit_settings_and_launch_options_win(self):
        settings = dict.fromkeys(HDR, "0")
        env = dict(SteamAppId="427", MANGOHUD_CONFIG="custom", **dict.fromkeys(WAYLAND, "0"))
        namespace = dict(user_settings=settings, g_session=SimpleNamespace(env=env))
        before = settings.copy(), env.copy()
        with patch.object(hook, "_request_policy", return_value=color()):
            self.assertTrue(hook.apply(namespace))
        self.assertEqual((settings, env), before)

    def test_bad_overlay_keeps_color_and_missing_lease_is_inert(self):
        env = dict(SteamGameId="427")
        namespace = dict(user_settings={}, g_session=SimpleNamespace(env=env))
        with patch.object(hook, "_request_policy", return_value=None):
            self.assertFalse(hook.apply(namespace))
        self.assertEqual(env, {"SteamGameId": "427"})
        with patch.object(hook, "_request_policy", return_value=color() | LIMIT), \
                patch.object(hook, "_container_overlay", side_effect=OSError):
            self.assertTrue(hook.apply(namespace))
        self.assertEqual(env, {"SteamGameId": "427"} | WAYLAND | HDR)


if __name__ == "__main__":
    unittest.main()
