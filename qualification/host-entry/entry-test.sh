#!/bin/bash
set -euo pipefail
umask 077
here=$(cd "$(dirname "$0")" && pwd)
v1="$PWD/qualification/frozen-v1/packaging/modules"
target=${CARGO_TARGET_DIR:-target}/debug
if command -v codex-project-build >/dev/null; then target=$(codex-project-build cargo-dir)/debug; fi
target=$(realpath "$target")
if (( $# > 1 )); then echo "usage: entry-test.sh [IMAGE]" >&2; exit 1; fi
input=(--ro-bind "$target/libamaterasu_host.so" /input/libamaterasu_host.so)
if [[ $# == 1 ]]; then input=(--ro-bind "$(realpath "$1")" /input); fi
bwrap --unshare-all --uid 0 --gid 0 --die-with-parent --tmpfs / \
  --ro-bind /usr/bin /usr/bin --ro-bind /usr/lib /usr/lib --ro-bind /usr/share /usr/share --symlink lib /usr/lib64 --symlink usr/lib /lib --symlink usr/lib64 /lib64 --symlink usr/bin /bin \
  --dev /dev --proc /proc --dir /run --dir /var/lib --dir /tmp --dir /home/test \
  "${input[@]}" \
  --ro-bind "$target/vibeshine-core" /linked --ro-bind "$target/vibeshine-module-state" /broker \
  --ro-bind "$PWD/web/node_modules" /node_modules --ro-bind /etc/fonts /etc/fonts --dir /dev/shm \
  --symlink /usr/lib/chromium/chromium /usr/local/bin/test-browser \
  --ro-bind "$v1" /producer --ro-bind "$v1/tests" /scripts \
  --ro-bind "$PWD/sdk/modules/web-console/test-host.py" /test-console.py \
  --ro-bind "$PWD/sdk/modules/web-console/pack.py" /pack.py --ro-bind "$PWD/web/dist" /dist \
  --ro-bind "$here/entry_fixtures.py" /entry_fixtures.py \
  --ro-bind "$here/entry_test.py" /entry_test.py \
  --clearenv --setenv PATH /usr/bin --setenv HOME /home/test \
  --setenv LANG C.UTF-8 --chdir /tmp /usr/bin/python3 -I -B /entry_test.py
