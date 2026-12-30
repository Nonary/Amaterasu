"""Build or install an operator-approved session plugin. Requires cryptography."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
from zipfile import ZipFile, ZIP_DEFLATED

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey, Ed25519PublicKey
from cryptography.hazmat.primitives.serialization import load_pem_private_key


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def encode(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":")).encode()


def plugin_id(value):
    require(re.fullmatch(r"[a-z][a-z0-9._-]{0,127}", value) and not value.endswith("."),
            "Invalid plugin ID")
    return value


def target(root, name):
    path = root
    for part in name.split("/"):
        require(re.fullmatch(r"[a-zA-Z0-9_][a-zA-Z0-9_ .-]*", part) and
                not part.endswith((" ", ".")), "Invalid package path")
        path = path / part
        require(not path.is_symlink() and not getattr(path, "is_junction", lambda: False)(),
                "Linked installation path")
    return path


def build(output, identity, library, key, files):
    signing = load_pem_private_key(key.read_bytes(), password=None)
    require(isinstance(signing, Ed25519PrivateKey), "Expected Ed25519 signing key")
    binary = library.read_bytes()
    tags = set(re.findall(rb"session-rust-v1-[0-9a-f]{16}", binary))
    require(len(tags) == 1, "Expected one SDK build identifier")
    manifest = encode(dict(contract="session/1", id=plugin_id(identity),
                           abi=tags.pop().decode(), sha256=digest(binary),
                           files={k: digest(v) for k, v in files.items()}))
    with ZipFile(output, "x", ZIP_DEFLATED, compresslevel=3) as archive:
        archive.writestr("manifest.json", manifest)
        archive.writestr("manifest.sig", signing.sign(manifest))
        archive.writestr("provider", binary)
        for name, data in files.items():
            archive.writestr("assets/" + name, data)
    print("Publisher", signing.public_key().public_bytes_raw().hex())
    print("Manifest SHA256", digest(manifest))


def verify(data, signature, publisher):
    Ed25519PublicKey.from_public_bytes(bytes.fromhex(publisher)).verify(signature, data)
    manifest = json.loads(data)
    require(manifest["contract"] == "session/1", "Unsupported contract")
    plugin_id(manifest["id"])
    return manifest


def layout(host, identity, manifest):
    root = target(host.parent, "session-plugins")
    base = target(root, identity)
    files = {}
    for name, pin in manifest["files"].items():
        require(name.split("/")[0].lower() not in ("session-plugins", "signed", "generations"),
                "Reserved destination")
        files[target(host.parent, name)] = pin
    library = "provider.dll" if host.suffix.lower() == ".exe" else "provider.so"
    return (target(root, identity + ".json"), target(base, library), files)


def install(host, package, publisher, grants, *, runner=None):
    with ZipFile(package) as archive:
        data, signature = archive.read("manifest.json"), archive.read("manifest.sig")
        manifest = verify(data, signature, publisher)
        identity = manifest["id"]
        # The installer is given an operator-trusted host. Signed installations
        # pin the ABI in the active SDK, never in their executable.
        expected = manifest["abi"]
        require(re.fullmatch(r"session-rust-v1-[0-9a-f]{16}", expected), "Invalid SDK build identifier")
        if (host.parent / "signed" / host.stem / "root.json").is_file():
            command = ([runner] if runner else []) + [host.resolve(), "session-plugins", "abi"]
            active = subprocess.check_output(command, text=True, timeout=30).strip()
            require(active == expected, "Host SDK build mismatch")
        else:
            require(expected.encode() in host.read_bytes(), "Host SDK build mismatch")
        approval, library, files = layout(host, identity, manifest)
        policy = json.loads(grants.read_bytes())
        require(isinstance(policy, dict), "Expected an operator grants object")
        receipt = encode(dict(id=identity, publisher=publisher, manifest_sha256=digest(data),
                              grants=policy))
        require(len(receipt) <= 65536 and len(data) <= 65536, "Oversized approval or manifest")
        require(not approval.exists() and not library.parent.exists(), "Already installed")
        contents = {library: archive.read("provider"),
                    library.parent / "manifest.json": data, library.parent / "manifest.sig": signature}
        require(digest(contents[library]) == manifest["sha256"], "Invalid library digest")
        for name in manifest["files"]:
            dest = target(host.parent, name)
            content = archive.read("assets/" + name)
            require(digest(content) == files[dest] and not dest.exists(), "Helper conflict or digest")
            contents[dest] = content
    # Never overwrite another installation. Publish the approval last.
    written = []
    try:
        for path, content in contents.items():
            path.parent.mkdir(parents=True, exist_ok=True)
            with path.open("xb") as file:
                written.append(path)
                file.write(content)
        pending = library.parent / "approval.tmp"
        with pending.open("xb") as file:
            written.append(pending)
            file.write(receipt)
        approval.hardlink_to(pending)
        written.append(approval)
        pending.unlink()
    except BaseException:
        for path in reversed(written):
            path.unlink(missing_ok=True)
        if library.parent.is_dir() and not any(library.parent.iterdir()):
            library.parent.rmdir()
        raise
    print("Installed", identity)


def remove(host, identity):
    identity = plugin_id(identity)
    root = target(host.parent, "session-plugins")
    approval = target(root, identity + ".json")
    receipt = json.loads(approval.read_bytes())
    base = target(root, identity)
    manifest_path = target(base, "manifest.json")
    signature_path = target(base, "manifest.sig")
    data = manifest_path.read_bytes()
    require(digest(data) == receipt["manifest_sha256"], "Changed installation")
    manifest = verify(data, signature_path.read_bytes(), receipt["publisher"])
    require(manifest["id"] == receipt["id"] == identity, "Identity mismatch")
    _, library, files = layout(host, identity, manifest)
    files[library] = manifest["sha256"]
    for path, pin in files.items():
        require(digest(path.read_bytes()) == pin, f"Preserving modified file {path}")
    approval.unlink()
    for path in [*files, signature_path, manifest_path]:
        path.unlink()
    if not any(base.iterdir()):
        base.rmdir()
    print("Removed", identity)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    pack = commands.add_parser("pack")
    pack.add_argument("id")
    pack.add_argument("library", type=Path)
    pack.add_argument("output", type=Path)
    pack.add_argument("--key", required=True, type=Path)
    add = commands.add_parser("install")
    add.add_argument("host", type=Path)
    add.add_argument("package", type=Path)
    add.add_argument("--publisher", required=True)
    add.add_argument("--grants", type=Path, required=True)
    drop = commands.add_parser("remove")
    drop.add_argument("host", type=Path)
    drop.add_argument("id")
    args = parser.parse_args()
    if args.command == "pack":
        build(args.output, args.id, args.library, args.key, {})
    elif args.command == "install":
        install(args.host.resolve(strict=True), args.package, args.publisher, args.grants)
    else:
        remove(args.host.resolve(strict=True), args.id)
