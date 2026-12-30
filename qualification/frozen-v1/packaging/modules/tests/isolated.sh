#!/bin/bash
# A frozen package, test feeds and optional receiver assets are read-only.
# No checkout, credentials, host sockets, GPU or input devices in the namespace.
set -euo pipefail
umask 077
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../.." && pwd)
package=$(realpath "$1")
feeds=$(realpath "$2")
frozen=$(realpath "$3")
shift 3
verify() { (cd "$package" && sha256sum --check --quiet "$frozen"); }
verify
opt=()
if [[ $2 == adoption ]]; then
  : "${LEGACY:?provide a read-only copy of the former host and broker}"
  opt+=(--ro-bind "$LEGACY" /legacy)
fi
if [[ -n ${CLIENT:-} ]]; then
  opt+=(--ro-bind "$CLIENT" /client)
fi
if [[ -n ${BROWSER_MODULES:-} ]]; then
  opt+=(--ro-bind "$BROWSER_MODULES" /node_modules --ro-bind /etc/fonts /etc/fonts
        --dir /dev/shm --ro-bind "$(dirname "$CHROMIUM")" /opt/test-browser --symlink "/opt/test-browser/$(basename "$CHROMIUM")" /usr/local/bin/test-browser)
fi
if [[ -n ${PROOF:-} ]]; then
  mkdir -p "$PROOF"
  opt+=(--bind "$PROOF" /proof)
fi
if [[ -e /etc/ld.so.cache ]]; then
  opt+=(--ro-bind /etc/ld.so.cache /etc/ld.so.cache)
fi
if [[ -L /usr/lib64 ]]; then
  opt+=(--symlink lib /usr/lib64)
elif [[ -d /usr/lib64 ]]; then
  opt+=(--ro-bind /usr/lib64 /usr/lib64)
fi
home=/home/test/.local/libexec/vibeshine2/modular
sandbox=(bwrap --unshare-all --uid 0 --gid 0)
driver=trial.py
if [[ $2 == account ]]; then
  # Keep separate host and vault UIDs within a private user namespace.
  sandbox=(unshare --map-auto --map-root-user --fork bwrap --unshare-pid --unshare-uts
           --unshare-net --unshare-ipc --unshare-cgroup-try
           --cap-add CAP_SETUID --cap-add CAP_SETGID --cap-add CAP_CHOWN)
  driver=account.py
  umask 022
fi
"${sandbox[@]}" --die-with-parent --tmpfs / \
  --dir /usr --dir /usr/local/libexec --dir /etc --dir "$home/signed" \
  --ro-bind /usr/bin /usr/bin --ro-bind /usr/lib /usr/lib --ro-bind /usr/share /usr/share \
  --symlink usr/lib /lib --symlink usr/lib64 /lib64 --symlink usr/bin /bin \
  --dev /dev --proc /proc --dir /run --dir /var/lib --dir /tmp --dir /home/test \
  --ro-bind "$package" /usr/local/libexec/vibeshine2 \
  --ro-bind "$package/vibeshine-core" "$home/vibeshine-core" \
  --ro-bind "$package/signed/vibeshine-core" "$home/signed/vibeshine-core" \
  --ro-bind "$feeds" /feeds --ro-bind "$here" /scripts \
  --ro-bind "$root/streaming-sdk/host/session_plugin.py" /session_plugin.py \
  --ro-bind "$root/crates/multiuser/runtime/linux.json" /operator.json \
  --ro-bind "$root/streaming-sdk/modules/web-console/test-host.py" /test-console.py \
  "${opt[@]}" --clearenv --setenv PATH /usr/bin --setenv HOME /home/test \
  --setenv LANG C.UTF-8 --chdir /tmp /usr/bin/python3 -I -B /scripts/"$driver" "$@"
verify
