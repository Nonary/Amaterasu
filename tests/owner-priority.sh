#!/bin/bash
# Pass the compiled SDK launcher and launch.rs integration-test fixture.
# Use a private mount namespace so no installed service or policy is touched.
set -euo pipefail
[[ $# == 2 && -x "$1" && -x "$2" ]]
helper=$(dirname "$0")/../packaging/linux/approve-stream-priority
unshare --user --map-root-user --map-auto --mount --propagation private sh -eu -s -- "$1" "$2" "$helper" <<'INNER'
mount -t tmpfs none /mnt
mkdir -m 755 /mnt/etc /mnt/usr /mnt/proc /mnt/dev
touch /mnt/dev/null
chmod 644 /mnt/dev/null
ln -s usr/lib /mnt/lib
ln -s usr/lib64 /mnt/lib64
for part in bin lib lib64; do mkdir -m 755 "/mnt/usr/$part"; mount --rbind "/usr/$part" "/mnt/usr/$part"; done
mount --rbind /proc /mnt/proc
base=/usr/local/libexec/vibeshine2
image=$base/frozen/vibeshine-core
policy=/etc/streaming-host/priority-v1.json
mkdir -p "/mnt$base/frozen"
chmod 755 /mnt /mnt/usr/local /mnt/usr/local/libexec "/mnt$base" "/mnt$base/frozen"
cp "$1" /mnt/launch
cp "$2" "/mnt$image"
cp "$3" /mnt/approve
chmod 755 /mnt/launch "/mnt$image" /mnt/approve
setcap cap_sys_nice=p /mnt/launch
printf 'alice:x:1:1:Fixture:/home/alice:/bin/sh\n' >/mnt/etc/passwd
digest=$(sha256sum "/mnt$image" | cut -d" " -f1)
review() { chroot /mnt /approve --uid 1 --image-sha256 "$digest" "$@"; }
desktop() { chroot /mnt /usr/bin/setpriv --reuid=1 --regid=1 --clear-groups "$@"; }
launch() { desktop /launch "$image" serve /home/alice/.local/state/vibeshine2/core.sqlite --init-port 48989 --lan "$@"; }
launch | grep -x adopted=false
plan=$(review | tail -1 | cut -d" " -f3)
test "${#plan}" = 64
if desktop /approve --uid 1 --image-sha256 "$digest" --approve "$plan" 2>/dev/null; then exit 1; fi
if review --approve wrong 2>/dev/null; then exit 1; fi
test ! -e "/mnt$policy"
review --approve "$plan"
test "$(stat -c '%u:%a' "/mnt$policy")" = 0:644
desktop /usr/bin/test ! -w "$policy"
launch extra | grep -x adopted=false
result=$(launch)
echo "$result" | grep -x adopted=true
echo "$result" | grep -x 'child sets=0,0,0,0'
echo "$result" | grep -x 'elevated nice=true'
mv "/mnt$policy" "/mnt$policy.withdrawn"
launch | grep -x adopted=false
echo 'Packaged scheduling approval, denied changes, child isolation and withdrawal passed'
INNER
