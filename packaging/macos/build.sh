#!/bin/bash
# Stage a local desktop host. No service starts, credentials or system installs.
set -euo pipefail

usage() {
    echo "usage: bash packaging/macos/build.sh OUTPUT_DIR CONTROLLER_CACHE [--debug] [--use-web-dist]" >&2
    exit 2
}

[[ $# -ge 2 ]] || usage
[[ $(uname -s) == Darwin ]] || { echo "Build this package on macOS." >&2; exit 1; }
mkdir -p "$1" "$2"
output=$(cd "$1" && pwd -P)
cache=$(cd "$2" && pwd -P)
shift 2
profile=release
web=build
for option in "$@"; do
    case "$option" in
        --debug) profile=dev ;;
        --use-web-dist) web=existing ;;
        *) usage ;;
    esac
done

cd "$(dirname "$0")/../.."
package=packaging/macos
sdk=sdk/modules/host/input-devices/macos
dest="$output/Amaterasu.app"
if [[ -e "$dest" || -L "$dest" ]]; then
    echo "Choose an output folder without an existing Amaterasu.app." >&2
    exit 1
fi
if [[ "$web" == build ]]; then
    (cd web && npm ci && npm run build)
fi
test -f web/dist/index.html || { echo "Missing web console build." >&2; exit 1; }
pkg-config --exists libavcodec libavutil libswscale opus || {
    echo "Install FFmpeg, Opus and pkg-config for this Mac first." >&2
    exit 1
}

stage=$(mktemp -d "$output/.amaterasu.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
app="$stage/Amaterasu.app"
bin="$app/Contents/MacOS"
resources="$app/Contents/Resources"
mkdir -p "$bin" "$resources/web"
cp "$package/Info.plist" "$app/Contents/"
plutil -lint "$app/Contents/Info.plist"
ditto web/dist "$resources/web"
cp "$package/README.md" "$resources/GettingStarted.md"
cp "$package/owner-recovery" "$resources/owner-recovery"
chmod 755 "$resources/owner-recovery"

# Cargo reports the artifact location for custom target directories and profiles.
cargo build --locked --profile "$profile" -p vibeshine-host --bin vibeshine-core \
    --message-format=json-render-diagnostics > "$stage/build.jsonl"
core=$(python3 - "$stage/build.jsonl" <<'PY'
import json
import sys

with open(sys.argv[1]) as lines:
    for line in lines:
        msg = json.loads(line)
        if (msg.get("reason") == "compiler-artifact" and
                msg["target"]["name"] == "vibeshine-core" and msg.get("executable")):
            print(msg["executable"])
            break
    else:
        sys.exit("Cargo did not report a vibeshine-core executable")
PY
)
cp "$core" "$bin/vibeshine-core"
# The core embeds the already signed transport. Preserve its exact bytes.
python3 - "$stage/build.jsonl" "$bin/console-transport" <<'PYTHON'
import json
import shutil
import sys
from pathlib import Path

with open(sys.argv[1]) as lines:
    images = {Path(msg["out_dir"]) / "console-transport"
              for msg in map(json.loads, lines)
              if msg.get("reason") == "build-script-executed" and
              "streaming-host-core" in msg["package_id"]}
if len(images) != 1:
    sys.exit("Expected exactly one matching console transport")
shutil.copyfile(images.pop(), sys.argv[2])
PYTHON
chmod 755 "$bin/console-transport"
codesign --verify --strict "$bin/console-transport"
xcrun clang -fobjc-arc -fblocks -O2 -Wall -Wextra -Wno-unused-parameter \
    -mmacosx-version-min=14.0 -framework AppKit -framework CoreGraphics \
    "$package/Launcher.m" -o "$bin/Amaterasu"

# Record the actual install names. These media libraries are supplied by
# the operator and are not copied from the build machine into the package.
otool -L "$bin/vibeshine-core" | tail -n +2 > "$resources/HostLibraries.txt"
for lib in libavcodec libavutil libswscale; do
    grep -F "/$lib." "$resources/HostLibraries.txt" >/dev/null || {
        echo "The host did not link $lib. Check the FFmpeg build." >&2
        exit 1
    }
done
bash "$sdk/bundle.sh" "$app" "$cache"

# Sign only our code. The nested USB receiver must retain its original
# signature and provisioning profile, including its Apple entitlement.
identity=${SIGN_IDENTITY:--}
sign=(--force --sign "$identity")
if [[ "$identity" == - ]]; then
    sign+=(--timestamp=none)
else
    sign+=(--timestamp)
fi
codesign "${sign[@]}" "$bin/vibeshine-core"
codesign "${sign[@]}" "$app"
codesign --verify --deep --strict "$app"
bash "$sdk/verify.sh" "$app"
# Launch through the same entry point as a local user. This command needs
# no Keychain record, screen access, network listener or administrator rights.
"$bin/Amaterasu" modules list > "$stage/modules"
test -s "$stage/modules"
mv "$app" "$dest"
echo "Desktop host built at $dest"
