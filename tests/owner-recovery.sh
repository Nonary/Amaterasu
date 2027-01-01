#!/bin/bash
# Exercise the packaged CLI and wire record in a disposable Linux namespace.
# No host machine approval, account changes, mount or certificate installation.
set -euo pipefail
helper=$(dirname "$0")/../packaging/macos/owner-recovery
[[ $EUID != 0 && -x $helper ]]
unshare --user --map-root-user --map-auto --mount --propagation private sh -eu -s -- "$helper" <<'INNER'
mount -t tmpfs none /mnt
mkdir -m 755 /mnt/private /mnt/private/etc /mnt/usr /mnt/dev
ln -s usr/bin /mnt/bin
ln -s usr/lib /mnt/lib
ln -s usr/lib64 /mnt/lib64
touch /mnt/dev/null
mount --rbind /usr /mnt/usr
cp "$1" /mnt/approve
chmod 755 /mnt /mnt/approve
record=/mnt/private/etc/streaming-host-owner-recovery-v1
request=$(printf '%064d' 0)
if chroot /mnt /approve 2>/dev/null; then exit 1; fi
test ! -e "$record"
issue() { printf '%s\nfixture\n%s\n' "$request" "$1" | script -qec 'chroot /mnt /approve' /dev/null; }
if issue CANCEL >/dev/null; then exit 1; fi
test ! -e "$record"
code=$(issue RECOVER | tr -d '\r' | tail -1)
test "${#code}" = 32
test "$(stat -c '%u:%a:%s' "$record")" = 0:644:212
test "$(head -1 "$record")" = recover-owner-v1
test "$(sed -n '2p' "$record")" = "$request"
test "$(sed -n '3p' "$record")" = "$(printf fixture | sha256sum | cut -d' ' -f1)"
test "$(tail -1 "$record")" = "$(printf '%s' "$code" | sha256sum | cut -d' ' -f1)"
chroot /mnt /usr/bin/setpriv --reuid=1 --regid=1 --clear-groups /usr/bin/test ! -w /private/etc/streaming-host-owner-recovery-v1
script -qec 'chroot /mnt /approve --withdraw' /dev/null </dev/null
test ! -e "$record"
echo 'Isolated recovery cancellation, approval, exact record, permissions and withdrawal passed.'
INNER
