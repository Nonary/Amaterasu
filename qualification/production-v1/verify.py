"""Check public production pins in CI and executable bytes on a release machine."""

import hashlib
import json
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
PIN = "76f5b7ec2c578113839c1e97714841e0d1dfcdb1dd5c6d64c1d486802aa81dbe"


def verify(path, expected):
    if path.is_symlink() or not path.is_file():
        raise ValueError(f"Missing or linked {path}")
    with path.open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != expected:
            raise ValueError(f"Frozen file changed: {path}")


def main():
    verify(HERE / "pins.json", PIN)
    pins = json.loads((HERE / "pins.json").read_bytes())
    verify(HERE / "root.json", pins["root"])
    verify(HERE.parent / "frozen-v1/packaging/modules/shell-v1.json", pins["inputs"])
    print("Production pin manifest and public trust verified")
    if len(sys.argv) > 1:
        package = Path(sys.argv[1])
        for platform, name in [
            ("linux", "vibeshine-core"),
            ("windows", "vibeshine-core.exe"),
        ]:
            verify(package / platform / name, pins[platform])
            verify(package / platform / "signed/vibeshine-core/root.json", pins["root"])
            print(platform, pins[platform])


if __name__ == "__main__":
    main()
