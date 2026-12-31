#!/bin/bash
set -euo pipefail
umask 077
here=$(cd "$(dirname "$0")" && pwd)
prod=$(realpath "$1")
case "${2:-installed}" in
  installed|feed_test|integrate_test|interruption|package_trial) script="${2:-installed}" ;;
  *) exit 2 ;;
esac
entry="$PWD/qualification/host-entry"
v1="$PWD/qualification/frozen-v1/packaging/modules"
target=${CARGO_TARGET_DIR:-target}/debug
if command -v codex-project-build >/dev/null; then target=$(codex-project-build cargo-dir)/debug; fi
target=$(realpath "$target")
bwrap --unshare-all --uid 0 --gid 0 --die-with-parent --tmpfs / \
  --ro-bind /usr/bin /usr/bin --ro-bind /usr/lib /usr/lib --ro-bind /usr/share /usr/share --symlink lib /usr/lib64 --symlink usr/lib /lib --symlink usr/lib64 /lib64 --symlink usr/bin /bin \
  --dev /dev --proc /proc --dir /run --dir /var/lib --dir /tmp --dir /home/test \
  --ro-bind "$prod/client/linux" /client \
  --ro-bind "$prod/linux" /package --ro-bind "$prod/offers/linux" /offers --ro-bind "$here/pins.json" /pins.json \
  --ro-bind "$target/vibeshine-core" /linked --ro-bind "$target/vibeshine-module-state" /broker \
  --ro-bind "$PWD/web/node_modules" /node_modules --ro-bind /etc/fonts /etc/fonts --dir /dev/shm \
  --symlink /usr/lib/chromium/chromium /usr/local/bin/test-browser \
  --ro-bind "$v1" /producer --ro-bind "$v1/tests" /scripts \
  --ro-bind "$PWD/sdk/modules/web-console/test-host.py" /test-console.py \
  --ro-bind "$PWD/sdk/modules/web-console/pack.py" /pack.py --ro-bind "$prod/original-dist" /dist --ro-bind "$PWD/web/dist" /next-dist \
  --ro-bind "$entry/entry_fixtures.py" /entry_fixtures.py \
  --ro-bind "$entry/entry_test.py" /entry_test.py \
  --ro-bind "$here/interruption.py" /interruption.py \
  --ro-bind-try "$prod/reject/linux" /reject \
  --ro-bind "$here/integrate_test.py" /integrate_test.py \
  --ro-bind "$here/feed_test.py" /feed_test.py \
  --ro-bind "$here/package_trial.py" /package_trial.py \
  --ro-bind "$here/installed.py" /installed.py \
  --clearenv --setenv PATH /usr/bin --setenv HOME /home/test \
  --setenv LANG C.UTF-8 --chdir /tmp /usr/bin/python3 -I -B "/$script.py"
