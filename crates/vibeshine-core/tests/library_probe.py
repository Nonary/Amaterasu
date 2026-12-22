#!/usr/bin/python3
"""Disposable animated application for the opt-in Moonlight Library test."""
import os
import sys
import gi

gi.require_version("Gtk", "4.0")
from gi.repository import GLib, Gtk

root = sys.argv[1]
app = Gtk.Application(application_id="org.vibeshine.LibraryProbe")

def activate(application):
    window = Gtk.ApplicationWindow(application=application, title="Vibeshine Library Probe")
    window.set_default_size(1024, 600)
    area = Gtk.DrawingArea()
    counter = [0]
    def draw(_area, cr, width, height):
        n = counter[0]
        cr.set_source_rgb((n % 20) / 20.0, ((n + 7) % 20) / 20.0, 0.3)
        cr.paint()
        cr.set_source_rgb(1, 1, 1)
        marker = f"VIBESHINE PROBE {n:05d}"
        cr.set_font_size(100)
        # Keep the whole marker readable inside the fixture window, even
        # when the compositor scales it for a 4K output.
        extent = cr.text_extents(marker).x_advance
        if extent > max(1, width - 80):
            cr.set_font_size(100 * max(1, width - 80) / extent)
        cr.move_to(40, height / 2)
        cr.show_text(marker)
    def tick():
        counter[0] += 1
        area.queue_draw()
        return True
    area.set_draw_func(draw)
    window.set_child(area)
    window.present()
    with open(os.path.join(root, "pid"), "w", encoding="ascii") as f:
        f.write(str(os.getpid()))
    GLib.timeout_add(100, tick)
app.connect("activate", activate)
app.run([])
