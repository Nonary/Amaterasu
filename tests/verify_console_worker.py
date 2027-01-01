"""Offline test of the native module digest covering the embedded transport.

Use a clean linked host module and its exact build output. No release keys,
package publication, system trust changes, or host process are involved.
"""
import argparse
import hashlib
import mmap
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "qualification/frozen-v1/packaging/modules"))
import release


def check(image, worker, platform):
    key = release.Ed25519PrivateKey.generate()
    quorum = {"threshold": 1, "keys": [release.public(key)]}
    descriptor = release.prepare("amaterasu.fixture", platform, "host.entry", image,
                                 kind="entry", ready_on="serve")
    signed = release.sign("artifact", descriptor, [key])
    verified = release.verify(quorum, "artifact", signed)
    expected = worker.read_bytes()
    if not expected:
        raise ValueError("empty transport")
    with image.open("rb") as stream, mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_COPY) as view:
        offset = view.find(expected)
        if offset < 0 or hashlib.sha256(view).hexdigest() != verified["sha256"]:
            raise ValueError("embedded transport or native digest mismatch")
        # Prove that a change to the embedded bytes invalidates this identity.
        # The copy-on-write mapping never modifies the input on disk.
        view[offset] ^= 1
        if hashlib.sha256(view).hexdigest() == verified["sha256"]:
            raise ValueError("modified worker accepted")
    if release.digest(image) != verified["sha256"]:
        raise ValueError("native image changed during qualification")
    print("Ephemeral native endorsement, exact embedded worker and changed-byte rejection passed")
    print("Native SHA-256", verified["sha256"])
    print("Transport SHA-256", hashlib.sha256(expected).hexdigest())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("image", type=Path)
    parser.add_argument("worker", type=Path)
    parser.add_argument("--platform", choices=["linux", "windows"], required=True)
    args = parser.parse_args()
    check(args.image, args.worker, args.platform)
