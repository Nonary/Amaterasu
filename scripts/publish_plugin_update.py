#!/usr/bin/env python3
"""Preserve Amaterasu's publisher entry point for existing release jobs."""
from pathlib import Path
import runpy


_publisher = runpy.run_path(str(Path(__file__).resolve().parents[1] / "sdk/host-plugins/tools/publish_plugin_update.py"))
publish = _publisher["publish"]
sign = _publisher["sign"]

if __name__ == "__main__":
    _publisher["main"]()
