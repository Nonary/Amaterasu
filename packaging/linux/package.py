"""Stage a Linux x86-64 host installation under a new DESTDIR."""
import argparse
from pathlib import Path
import shutil
import sys
import tempfile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from frozen import verified_files, verify_linux_sockets


def stage(package, helpers, output, pyrowave=None):
    files = verified_files(package, "linux")
    if output.exists():
        raise ValueError("choose a new staging directory")
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output.parent) as temp:
        tree = Path(temp) / "stage"
        libexec = tree / "usr/local/libexec/vibeshine2"
        for name, source in files.items():
            target = libexec / "frozen" / name
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source, target)
            target.chmod(0o755 if name == "vibeshine-core" else 0o644)
        verified_files(libexec / "frozen", "linux")
        verify_linux_sockets(libexec / "frozen")
        # Keep the complete privileged display update out of the generic copy.
        # The installer stops stale listeners before replacing their definitions.
        display = tree / "virtual-screen"
        (display / "helpers").mkdir(parents=True)
        for name in ("install-virtual-screen.py", "vibeshine2-virtual-capture.socket",
                     "vibeshine2-virtual-capture@.service", "shared-pool/vibeshine2-core-control.socket",
                     "shared-pool/vibeshine2-core-control@.service",
                     "shared-pool/vibeshine2-core-control@.service.d/managed-helper.conf",
                     "shared-pool/vibeshine2-virtual-capture@.service.d/control-grant.conf"):
            target = display / name
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(HERE / name, target)
            target.chmod(0o644)
        for name in ("streaming-host-launch", "vibeshine-module-state", "vibeshine-vkms",
                     "vibeshine-vkms-peercred", "streaming-host-virtual-screen-capture"):
            src = helpers / name
            if src.is_symlink() or not src.is_file() or not src.stat().st_mode & 0o111:
                raise ValueError(f"missing executable helper {name}")
            dest = libexec if name in ("streaming-host-launch", "vibeshine-module-state") else display / "helpers"
            shutil.copyfile(src, dest / name)
            (dest / name).chmod(0o755)
        license_file = tree / "usr/local/share/licenses/vibeshine2/libvirtualdisplay.LICENSE"
        license_file.parent.mkdir(parents=True)
        shutil.copyfile(helpers / license_file.name, license_file)
        license_file.chmod(0o644)
        shutil.copyfile(HERE / "publish-display-session", libexec / "publish-display-session")
        (libexec / "publish-display-session").chmod(0o755)
        shutil.copyfile(HERE / "approve-stream-priority", libexec / "approve-stream-priority")
        (libexec / "approve-stream-priority").chmod(0o755)
        shutil.copyfile(HERE / "amaterasu-portable", libexec / "amaterasu-portable")
        (libexec / "amaterasu-portable").chmod(0o755)
        shutil.copyfile(HERE / "amaterasu-lightdm", libexec / "amaterasu-lightdm")
        (libexec / "amaterasu-lightdm").chmod(0o755)
        shutil.copyfile(HERE.parents[1] / "sdk/host-runtime/service/linux/greeter.py", libexec / "greeter.py")
        (libexec / "greeter.py").chmod(0o644)
        proton = libexec / "frozen/proton"
        proton.mkdir()
        sdk = HERE.parents[1] / "sdk/host-runtime/proton"
        for src in (HERE / "proton/install_hook.py", sdk / "vibeshine_limiter.py", sdk / "LICENSE"):
            shutil.copyfile(src, proton / src.name)
            (proton / src.name).chmod(0o644)
        if pyrowave:
            codec = libexec / "frozen/pyrowave"
            codec.mkdir()
            library = "libpyrowave-shared.so.1.0.0"
            shutil.copyfile(pyrowave / library, codec / library)
            (codec / library).chmod(0o755)
            notices = tree / "usr/local/share/licenses/vibeshine2/pyrowave"
            notices.mkdir(parents=True)
            for name in ("PyroWave", "VENDOR.txt", "Granite", "Volk.md", "Vulkan-Headers.md"):
                shutil.copyfile(pyrowave / "licenses" / name, notices / name)
                (notices / name).chmod(0o644)
        for scope, names in (
            ("user", ["vibeshine2-core.service", "vibeshine2-display-session.service", "vibeshine2-greeter.service"]),
            ("system", ["vibeshine2-state@.service"]),
        ):
            dest = tree / "etc/systemd" / scope
            dest.mkdir(parents=True)
            for name in names:
                shutil.copyfile(HERE / name, dest / name)
                (dest / name).chmod(0o644)
        for directory in [tree, *tree.rglob("*")]:
            if directory.is_dir():
                directory.chmod(0o755)
        tree.rename(output)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path, help="signed Linux package")
    parser.add_argument("helpers", type=Path, help="release binaries for platform integration")
    parser.add_argument("output", type=Path, help="new DESTDIR")
    parser.add_argument("--pyrowave", type=Path, help="optional build-pyrowave output with licenses")
    args = parser.parse_args()
    stage(args.package, args.helpers, args.output, args.pyrowave)
