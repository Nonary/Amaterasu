#!/bin/sh
# Run with namespace root (or in CI as root). Real host state is never mounted.
set -eu
broker=$1
core=$2
test_dir=$(dirname "$0")
exec bwrap --die-with-parent --unshare-pid --unshare-net --unshare-ipc \
    --cap-add CAP_CHOWN --cap-add CAP_DAC_OVERRIDE --cap-add CAP_SETUID --cap-add CAP_SETGID \
    --tmpfs / --ro-bind /usr /usr --symlink usr/lib /lib --symlink usr/lib64 /lib64 \
    --symlink usr/bin /bin --dev /dev --proc /proc --dir /var --dir /var/lib \
    --dir /run --perms 01777 --dir /tmp --ro-bind "$broker" /broker --ro-bind "$core" /core \
    --ro-bind "$test_dir/protected_linux.py" /test.py --clearenv --setenv PATH /usr/bin \
    /usr/bin/python3 -I -B /test.py
