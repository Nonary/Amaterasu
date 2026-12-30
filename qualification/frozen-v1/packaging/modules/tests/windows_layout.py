"""Bound native image paths before starting a frozen Windows host."""

import ctypes
import json

# Both AllyTwo bug checks had 280-unit NT paths on AMD's image notification
# stack. This is a conservative trial budget, not a known driver threshold.
MAX_IMAGE_UNITS = 255


def profile_directory():
    # Keep the existing per-user isolation without the deep %TEMP% prefix.
    # Resolve CSIDL_PROFILE through Windows, not an elevated caller's env.
    profile = ctypes.create_unicode_buffer(260)
    if ctypes.windll.shell32.SHGetFolderPathW(None, 0x28, None, 0, profile):
        raise OSError("Cannot resolve the local user profile")
    return profile.value


def nt_directory(folder):
    # A DOS path can fit MAX_PATH while the kernel's image name does not.
    path = folder.resolve(strict=True)
    device = ctypes.create_unicode_buffer(1024)
    if len(path.drive) != 2 or not ctypes.windll.kernel32.QueryDosDeviceW(
        path.drive, device, len(device)
    ):
        raise OSError("Cannot resolve the native trial volume")
    if not device.value.startswith("\\Device\\HarddiskVolume"):
        raise ValueError("Use a local Windows volume for native trials")
    return device.value + str(path)[2:]


def image_budget(directory, manifests):
    # Mirror Store::open and Store::image. The trust pin and graph ID are
    # fixed-width SHA-256 hex strings. Only the shell authenticates releases.
    digest = "0" * 64
    prefix = f"{directory}\\generations\\{digest}\\vibeshine-core\\{digest}\\"
    longest = 0
    for manifest in manifests:
        graph = json.loads(json.loads(manifest.read_bytes())["signed"])
        for item in graph["modules"]:
            module = json.loads(item["signed"])
            if module["kind"] == "data":
                continue
            name = module["file"]
            units = len((prefix + name).encode("utf-16-le")) // 2
            if units > MAX_IMAGE_UNITS:
                raise ValueError(
                    f"Windows image path too long for {name}: {units} UTF-16 units "
                    f"(limit {MAX_IMAGE_UNITS}); use a shorter local trial path"
                )
            longest = max(longest, units)
    return longest


def check_install(package, offers):
    seed = package / "signed/vibeshine-core/release.json"
    return image_budget(nt_directory(package), [seed, *offers.glob("*/release.json")])
