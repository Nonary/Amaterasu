"""Prepare a one-use recovery verifier for the local host operator."""
import hashlib
import secrets
import sys

def main() -> None:
    if not sys.stdout.isatty() or not sys.stdin.isatty():
        raise SystemExit("Use a private interactive terminal on the host.")
    code = secrets.token_hex(16)
    digest = hashlib.sha256(code.encode("ascii")).hexdigest()
    print("Keep the next code private. Enter it only on this host while idle.")
    print(code)
    print("Give only this verifier to the host service for one start.")
    print("STREAMING_ADMIN_RECOVERY_SHA256=" + digest)

if __name__ == "__main__":
    main()
