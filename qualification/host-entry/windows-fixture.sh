#!/bin/bash
# Assemble a private MinGW ABI test bundle. Signatures here authorize no installed shell.
set -euo pipefail
umask 077
if [[ $# != 3 ]]; then
  echo 'usage: windows-fixture.sh WINDOWS_TARGET_DIR MINGW_BIN NEW_OUTPUT_DIR' >&2
  exit 1
fi
here=$(cd "$(dirname "$0")" && pwd)
dest=$(realpath -m "$3")
mkdir "$dest"
mkdir -p "$dest/packaging/modules/tests" "$dest/streaming-sdk/modules/web-console"
v1=qualification/frozen-v1/packaging/modules
cp "$v1"/{release,linkage}.py "$dest/packaging/modules/"
cp "$v1"/tests/{windows_layout,windows_native,windows_service,wire}.py "$dest/packaging/modules/tests/"
cp sdk/modules/web-console/test-host.py "$dest/streaming-sdk/modules/web-console/"
cp sdk/modules/web-console/pack.py "$dest"
cp "$here"/{entry_test,entry_fixtures}.py "$dest"
cp -r web/dist "$dest/"
cp "$2"/{libstdc++-6,libwinpthread-1,libgcc_s_seh-1}.dll "$dest"
cp "$1"/{amaterasu_host.dll,vibeshine-core.exe} "$dest"
cd "$dest"
python3 -IB entry_fixtures.py
tar czf trial.tar.gz base next dist packaging streaming-sdk lib*.dll vibeshine-core.exe entry_test.py
sha256sum trial.tar.gz
