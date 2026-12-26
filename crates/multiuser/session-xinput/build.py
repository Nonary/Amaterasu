"""Build opt-in x64 XInput libraries with a MinGW-w64 UCRT toolchain."""

import argparse
from pathlib import Path
import subprocess
import tempfile

SOURCE = Path(__file__).resolve().parent


def build(compiler: str, output: Path):
    output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as temp:
        obj = str(Path(temp) / "provider.o")
        subprocess.run([compiler, "-std=c++20", "-O2", "-Wall", "-Wextra",
                        "-c", "provider.cpp", "-o", obj], cwd=SOURCE, check=True)
        for version in ("1_1", "1_2", "1_3", "1_4", "9_1_0"):
            exports = "1_1" if version == "1_2" else version
            subprocess.run([compiler, "-static", "-s", "-shared", obj,
                            f"exports/{exports}.def", "-o",
                            str(output / f"xinput{version}.dll")], cwd=SOURCE, check=True)
    (output / "LICENSE").write_bytes((SOURCE / "LICENSE").read_bytes())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--compiler", default="g++")
    args = parser.parse_args()
    build(args.compiler, args.output.resolve())
