"""Bundle a release host, built web console and licensed Windows runtime files."""

import argparse
import os
import subprocess
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
HOST_CRATES = ROOT / "sdk/host-runtime/crates"
SEAT_HELPERS = HOST_CRATES / "multiuser/windows"
NAME = "Amaterasu-Windows-x64"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("host", type=Path, help="release vibeshine-core.exe")
    parser.add_argument("runtime", type=Path, help="FFmpeg 9 and Opus DLLs with licenses/")
    parser.add_argument("output", type=Path, help="new ZIP file")
    parser.add_argument("--session-xinput", type=Path, help="optional x64 session XInput runtime directory")
    parser.add_argument("--remote-display", type=Path, help="optional built SunshineSeatDisplay.dll")
    parser.add_argument("--peer-worker", type=Path, help="optional built streaming-peer-worker.exe")
    parser.add_argument("--module-state", type=Path, help="optional trusted vibeshine-module-state.exe")
    parser.add_argument("--runtime-lock", type=Path, help="reviewed SHA256SUMS for all runtime DLLs and Runtime-NOTICES.txt")
    parser.add_argument("--objdump", type=Path, help="GNU objdump.exe to check x64 imports with --runtime-lock")
    args = parser.parse_args()
    if bool(args.runtime_lock) != bool(args.objdump):
        parser.error("--runtime-lock and --objdump must be used together")
    web = ROOT / "web/dist"
    files = {
        "vibeshine-core.exe": args.host,
        "amaterasu-seat.exe": args.host.with_name("amaterasu-seat.exe"),
        "Amaterasu-Worker.ps1": HOST_CRATES / "core/src/moonlight/library/windows/process/worker.ps1",
        "addons/AmaterasuSeat.addon64": args.host.parent / "examples/seat_pacing.dll",
        "streaming-host-display.exe": args.host.with_name("streaming-host-display.exe"),
        "streaming-host-remote-hdr.exe": args.host.with_name("streaming-host-remote-hdr.exe"),
        "docs/multiuser.md": ROOT / "crates/multiuser/README.md",
        "docs/NOTICES.txt": HOST_CRATES / "multiuser/NOTICES.txt",
        "Install-DisplayService.ps1": HERE / "Install-DisplayService.ps1",
    }
    for name in ("Amaterasu.cmd", "README.txt", "Start-Multiuser.ps1", "Set-MultiseatAccount.ps1", "Start-ProfileGame.ps1"):
        files[name] = HERE / name
    for name in ("ChildDesktop.cs", "ManagedSeatController.cs", "ManagedSeatController.ps1"):
        files[name] = SEAT_HELPERS / name
    for name in (
        "avcodec-63.dll", "avutil-61.dll", "swresample-7.dll", "swscale-10.dll",
        "libopus-0.dll", "licenses/FFmpeg-LICENSE.txt", "licenses/FFmpeg-README.txt",
        "licenses/Opus-COPYING.txt",
    ):
        files[name] = args.runtime / name
    for name in ("web-console.md", "module-state.md", "encode.md", "apollo-compatibility.md"):
        files[f"docs/{name}"] = ROOT / "docs" / name
    if args.peer_worker:
        files["libexec/streaming-peer-worker.exe"] = args.peer_worker
    if args.module_state:
        files["vibeshine-module-state.exe"] = args.module_state
    if args.session_xinput:
        files["SessionXInput/README.md"] = HOST_CRATES / "multiuser/session-xinput/README.md"
        for name in ("xinput1_1.dll", "xinput1_2.dll", "xinput1_3.dll", "xinput1_4.dll", "xinput9_1_0.dll", "LICENSE"):
            files[f"SessionXInput/{name}"] = args.session_xinput / name
    if args.remote_display:
        files["ManagedDisplay/SunshineSeatDisplay.dll"] = args.remote_display
        for path in sorted((SEAT_HELPERS / "ManagedDisplay").iterdir()):
            if path.suffix in {".cpp", ".def", ".cmd", ".md", ".ps1"} or path.name == "LICENSE":
                files[f"ManagedDisplay/{path.name}"] = path
    files["web/index.html"] = web / "index.html"
    for path in sorted(web.rglob("*")):
        if path.is_file():
            files[f"web/{path.relative_to(web).as_posix()}"] = path
    for path in files.values():
        if not path.is_file():
            parser.error(f"missing package input {path}")
    if args.runtime_lock:
        from runtime_imports import complete_runtime
        if os.name != "nt":
            parser.error("runtime import verification requires native Windows")
        try:
            images = complete_runtime(files, args.runtime, args.runtime_lock, args.objdump,
                                      Path(os.environ["SystemRoot"]) / "System32")
        except (OSError, ValueError, subprocess.SubprocessError) as error:
            parser.error(str(error))
        print(f"Verified Windows runtime imports for {images} images")
    with ZipFile(args.output, "x", ZIP_DEFLATED, compresslevel=3) as archive:
        for name, path in files.items():
            archive.write(path, f"{NAME}/{name}")


if __name__ == "__main__":
    main()
