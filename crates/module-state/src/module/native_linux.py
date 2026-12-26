# This fixed bootstrap inherits the host identity. There is no user command,
# plugin path, privilege acquisition or interpreter fallback.
import os
import sys

os.closerange(3, 2**31 - 1)
import ctypes
import fcntl
import resource
import signal
import socket

parent, uid = map(int, sys.argv[1:])
if os.getresuid() != (uid, uid, uid):
    sys.exit("native plugin identity mismatch")
# The host's dedicated plugin reaper created this process. Arm the signal
# before checking its parent, covering host death during Python startup.
PR_SET_PDEATHSIG = 1
if ctypes.CDLL(None).prctl(PR_SET_PDEATHSIG, signal.SIGKILL, 0, 0, 0) != 0 or os.getppid() != parent:
    sys.exit("native plugin owner unavailable")
resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
os.umask(0o077)


def receive(channel, expected):
    marker, fds, flags, _ = socket.recv_fds(channel, 1, 1)
    if marker != expected or len(fds) != 1 or flags & socket.MSG_CTRUNC:
        sys.exit("native plugin launch descriptor missing")
    os.set_inheritable(fds[0], False)
    return fds[0]


# Leave any granted SDK capability descriptor queued for the worker.
channel = socket.socket(fileno=2)
image = receive(channel, b"I")
approval = receive(channel, b"A")
channel.detach()
required = fcntl.F_SEAL_WRITE | fcntl.F_SEAL_GROW | fcntl.F_SEAL_SHRINK | fcntl.F_SEAL_SEAL
if fcntl.fcntl(image, fcntl.F_GET_SEALS) & required != required:
    sys.exit("native plugin image is not immutable")
env = {k: v for k, v in os.environ.items() if k.startswith("VIBESHINE_")}
with socket.socket(fileno=approval) as gate:
    gate.sendall(b"?")
    if gate.recv(1) != b"+":
        sys.exit("native plugin approval withdrawn")
os.execve(image, ["amaterasu-native"], env)
