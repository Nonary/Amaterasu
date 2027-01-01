"""Exercise Wayland consent without requesting access to anyone's screen."""
import json
import os
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch
from gi.repository import GLib

temp = tempfile.TemporaryDirectory()
with patch.dict(os.environ, XDG_STATE_HOME=temp.name):
    app = runpy.run_path(str(Path(__file__).with_name("launch")))
temp.cleanup()


class Portal:
    """Mimic the request path and the asynchronous portal response."""
    def __init__(self, cancel=False):
        self.cancel = cancel
        self.methods = []

    def get_unique_name(self):
        return ":1.25"

    def signal_subscribe(self, _name, _interface, signal, path, _args, _flags, callback):
        if signal == "Response":
            self.callback = callback
            self.expected = path
        return 1

    def signal_unsubscribe(self, _sub):
        pass

    def call_sync(self, name, obj, interface, method, args, *_):
        self.methods.append(method)
        if method == "Close":
            return
        options = args.unpack()[-1]
        path = f"{obj}/request/1_25/{options['handle_token']}"
        if path != self.expected:
            raise AssertionError("Wrong subscription")
        values = {}
        if method == "CreateSession":
            values["session_handle"] = GLib.Variant("s", obj + "/session/test")
        elif method == "Start":
            values["streams"] = GLib.Variant("a(ua{sv})", [(75, {})])
        code = int(method == "Start" and self.cancel)
        response = GLib.Variant("(ua{sv})", (code, values))
        GLib.idle_add(self.callback, self, name, path, interface, "Response", response)
        return GLib.Variant("(o)", (path,))


class ConsentTest(unittest.TestCase):
    def sharing(self, portal, nodes):
        desktop = app["Desktop"].__new__(app["Desktop"])
        with patch.dict(os.environ, WAYLAND_DISPLAY="wayland-test"), \
             patch.object(app["Gio"], "bus_get_sync", return_value=portal), \
             patch("subprocess.check_output", return_value=json.dumps(nodes)), \
             patch("time.sleep"):
            try:
                return desktop.source()
            finally:
                desktop.release()

    def test_exact_serial(self):
        entries = [{"id": i, "type": "PipeWire:Interface:Node",
                    "info": {"props": {"object.serial": 1000 + i}}} for i in (42, 75)]
        bus = Portal()
        self.assertEqual(self.sharing(bus, entries), "pipewire:1075")
        self.assertEqual(bus.methods, ["CreateSession", "SelectSources", "Start", "Close"])

    def test_cancelled(self):
        bus = Portal(True)
        with self.assertRaisesRegex(RuntimeError, "cancelled"):
            self.sharing(bus, [])
        self.assertEqual(bus.methods[-1], "Close")

    def test_missing(self):
        with self.assertRaisesRegex(RuntimeError, "not visible"):
            self.sharing(Portal(), [{"id": 22}])


if __name__ == "__main__":
    unittest.main()
