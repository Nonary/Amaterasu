"""Adapt the pinned build graph in a private directory for Windows GNU."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "host-entry"))
from build_linux import stage_source


def stage_windows(stage):
    stage_source(stage)
    for directory in [
        "host-runtime/crates/" + part
        for part in ("windows-capture", "multiuser", "gamepad-reports")
    ] + ["modules/seat-helpers"]:
        manifest = stage / "sdk" / directory / "Cargo.toml"
        if "[lib]" in manifest.read_text():
            raise ValueError(f"review {manifest} first")
        with manifest.open("a") as out:
            out.write('\n[lib]\ncrate-type = ["dylib"]\n')

    host = stage / "sdk/host"
    for name, version in [
        ("windows", "0.62"),
        ("log", "0.4"),
        ("bitflags", "2"),
        ("getrandom03", "0.3"),
    ]:
        with (host / "Cargo.toml").open("a") as out:
            out.write(f"\n[dependencies.{name}]\n")
            if name == "getrandom03":
                out.write('package="getrandom"\n')
            out.write(f'version="{version}"\n')
        with (host / "src/lib.rs").open("a") as out:
            out.write(f"\nextern crate {name};\n")
    # Include the run-time Opus dependency in the exact PE import closure.
    with (stage / "sdk/modules/host/audio/src/opus.rs").open("a") as out:
        out.write("""
#[link(name = "libopus-0", kind = "raw-dylib")]
unsafe extern "C" {
    fn opus_get_version_string() -> *const std::ffi::c_char;
}
#[used]
static OPUS_IMPORT: unsafe extern "C" fn() -> *const std::ffi::c_char = opus_get_version_string;
""")


if __name__ == "__main__":
    stage_windows(Path(sys.argv[1]).resolve())
