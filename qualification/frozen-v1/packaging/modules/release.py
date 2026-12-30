"""Issue project metadata and delta payloads. Signing keys never enter a package.

The bootstrap consumes the same format for baseline, replacement and recovery.
Requires Python 3.11+ and cryptography. Signing is an offline producer operation.
"""

import argparse
import hashlib
import json
import shutil
import time
from pathlib import Path

import linkage
from cryptography.exceptions import InvalidSignature
from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric.ed25519 import (
    Ed25519PrivateKey,
    Ed25519PublicKey,
)


def canonical(document):
    return json.dumps(document, sort_keys=True, separators=(",", ":"), allow_nan=False)


def save(path, document):
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("x", encoding="utf8", newline="\n") as stream:
        stream.write(canonical(document) + "\n")


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def public(key):
    if isinstance(key, Ed25519PrivateKey):
        key = key.public_key()
    if not isinstance(key, Ed25519PublicKey):
        raise TypeError("expected an Ed25519 public key")
    return key.public_bytes_raw().hex()


def key(path):
    material = Path(path).read_bytes()
    if material.startswith(b"-----BEGIN PUBLIC KEY-----"):
        return serialization.load_pem_public_key(material)
    value = serialization.load_pem_private_key(material, password=None)
    if not isinstance(value, Ed25519PrivateKey):
        raise TypeError("expected an Ed25519 signing key")
    return value


def quorum(keys, threshold=1):
    members = sorted({public(k) for k in keys})
    if not 1 <= threshold <= len(members) <= 16:
        raise ValueError("invalid threshold")
    return {"threshold": threshold, "keys": members}


def root(project, version, keys, *, threshold=1, expires=None):
    def role(name, ids, kinds, grants=()):
        return {
            "ids": ids,
            "kinds": kinds,
            "grants": list(grants),
            "quorum": quorum(keys[name]),
        }

    if project in ("amaterasu.pool", "amaterasu.control"):
        prefix = project.split(".")[1]
        publishers = {
            "broker": role(
                "broker", [prefix + ".*"], ["entry", "data"], ["native", "bash"]
            )
        }
    elif project in ("amaterasu.desktop", "amaterasu.seat-display"):
        prefix = project.split(".")[1]
        publishers = {
            "broker": role(
                "broker", [prefix + ".*"], ["entry", "data"], ["native", "python3"]
            )
        }
    elif project in (
        "amaterasu.state",
        "amaterasu.capture",
        "amaterasu.display",
        "amaterasu.hdr",
        "amaterasu.seat",
    ):
        prefix = project.split(".")[1]
        publishers = {
            "broker": role("broker", [prefix + ".*"], ["entry", "library"], ["native"])
        }
    elif project == "amaterasu.host":
        publishers = {
            "native": role(
                "native",
                ["host.*", "runtime.*"],
                ["entry", "library"],
                ["native", "session-extension"],
            ),
            "pairing": role("pairing", ["host.pairing-policy"], ["data"]),
            "console": role("console", ["host.ui"], ["data"]),
        }
    else:
        raise ValueError("unknown distribution project")
    document = {
        "project": project,
        "protocol": 1,
        "version": version,
        "expires": expires or int(time.time()) + 365 * 86400,
        "root": quorum(keys["root"], threshold),
        "releases": quorum(keys["release"]),
        "publishers": publishers,
    }
    signing_keys(document)
    return document


def signing_keys(document):
    roles = [document["root"], document["releases"]]
    roles.extend(p["quorum"] for p in document["publishers"].values())
    keys = [bytes.fromhex(k) for role in roles for k in role["keys"]]
    if len(keys) != len(set(keys)):
        raise ValueError("signing roles need distinct keys")
    return set(keys)


def sign(kind, document, keys):
    body = canonical(document)
    message = f"amaterasu/v1/{kind}\0{body}".encode()
    return {"signed": body, "signatures": sorted({k.sign(message).hex() for k in keys})}


def export(name, major=1, minor=0):
    return {"name": name, "major": major, "minor": minor}


def require(provider, name, major=1, minor=0):
    return {"from": provider, **export(name, major, minor)}


def prepare(project, platform, module_id, path, **options):
    descriptor = {
        "id": module_id,
        "project": project,
        "platform": platform,
        "kind": "library",
        "publisher": "native",
        "file": path.name,
        "version": 1,
        "grants": ["native"],
    }
    descriptor.update(options)
    return {**descriptor, "size": path.stat().st_size, "sha256": digest(path)}


def stage_object(folder, module, path):
    objects = folder / "objects"
    objects.mkdir(parents=True, exist_ok=True)
    target = objects / module["sha256"]
    if not target.exists():
        shutil.copyfile(path, target)
    if digest(target) != module["sha256"]:
        raise ValueError(f"payload changed during signing: {module['id']}")


def issue(folder, project, platform, sequence, modules, release_keys, *, expires=None):
    if len(modules) != len({json.loads(item["signed"])["id"] for item in modules}):
        raise ValueError("duplicate module")
    selection = {
        "protocol": 1,
        "project": project,
        "platform": platform,
        "sequence": sequence,
        "expires": expires or int(time.time()) + 30 * 86400,
        "modules": modules,
    }
    release = sign("release", selection, release_keys)
    save(folder / "release.json", release)
    return release


def baseline(folder, project, platform, definitions, keys):
    modules = []
    prepared = [
        prepare(project, platform, name, path, **options)
        for name, (path, options) in sorted(definitions.items())
    ]
    linkage.check(
        platform, prepared, [], {name: data[0] for name, data in definitions.items()}
    )
    for module in prepared:
        stage_object(folder, module, definitions[module["id"]][0])
        modules.append(sign("artifact", module, keys[module["publisher"]]))
    return issue(folder, project, platform, 1, modules, keys["release"])


def read_release(path):
    release = json.loads(json.loads(path.read_bytes())["signed"])
    modules = {json.loads(s["signed"])["id"]: s for s in release["modules"]}
    if len(modules) != len(release["modules"]):
        raise ValueError("duplicate module in input release")
    return release, modules


def verify(document, domain, signed):
    message = (f"amaterasu/v1/{domain}\0" + signed["signed"]).encode()
    votes = set()
    for encoded in document["keys"]:
        key = Ed25519PublicKey.from_public_bytes(bytes.fromhex(encoded))
        for signature in signed["signatures"]:
            try:
                key.verify(bytes.fromhex(signature), message)
            except InvalidSignature:
                continue
            votes.add(encoded)
            break
    if not 1 <= document["threshold"] <= len(votes):
        raise ValueError(f"missing {domain} endorsements")
    return json.loads(signed["signed"])


def trust_chain(directory):
    trust = json.loads((directory / "root.json").read_bytes())
    signing_keys(trust)
    yield trust
    chain = directory / "roots.json"
    if not chain.exists():
        return
    for envelope in json.loads(chain.read_bytes()):
        successor = verify(trust["root"], "root", envelope)
        if (
            successor["project"] != trust["project"]
            or successor["protocol"] != 1
            or successor["version"] != trust["version"] + 1
        ):
            raise ValueError("nonconsecutive root history")
        verify(successor["root"], "root", envelope)
        signing_keys(successor)
        yield successor
        trust = successor


def reseed(source, folder, selection, rotations=(), objects=()):
    """Author a fresh installation with the original pin and no private keys."""
    folder.mkdir(parents=True)
    shutil.copyfile(source / "root.json", folder / "root.json")
    previous = source / "roots.json"
    chain = json.loads(previous.read_bytes()) if previous.exists() else []
    chain.extend(json.loads(path.read_bytes()) for path in rotations)
    if chain:
        save(folder / "roots.json", chain)
    current = list(trust_chain(folder))[-1]
    doc = verify(current["releases"], "release", json.loads(selection.read_bytes()))
    if doc["project"] != current["project"]:
        raise ValueError("selection not issued for this seed")
    for signed in doc["modules"]:
        item = json.loads(signed["signed"])
        sha = item["sha256"]
        if len(sha) != 64 or not all(c in "0123456789abcdef" for c in sha):
            raise ValueError("invalid object digest")
        roots = [source / "objects", selection.parent / "objects", *objects]
        path = next(
            (directory / sha for directory in roots if (directory / sha).is_file()),
            None,
        )
        if path is None:
            raise ValueError("missing signed object " + sha)
        stage_object(folder, item, path)
    shutil.copyfile(selection, folder / "release.json")
    verify_seed(folder, doc["platform"])


def verify_seed(directory, platform):
    """Producer preflight. The installed verifier always checks again."""
    trust = list(trust_chain(directory))[-1]
    signed = json.loads((directory / "release.json").read_bytes())
    release = verify(trust["releases"], "release", signed)
    if (
        trust["protocol"] != 1
        or release["protocol"] != 1
        or release["project"] != trust["project"]
        or release["platform"] != platform
        or min(trust["expires"], release["expires"]) <= time.time()
    ):
        raise ValueError("wrong or expired seed")
    expected = {"root.json", "release.json"}
    if (directory / "roots.json").exists():
        expected.add("roots.json")
    ids = set()
    entries = 0
    for item in release["modules"]:
        role = trust["publishers"][json.loads(item["signed"])["publisher"]]
        module = verify(role["quorum"], "artifact", item)
        name, sha = module["id"], module["sha256"]
        if (
            module["project"] != trust["project"]
            or module["platform"] != platform
            or name in ids
            or not any(
                name.startswith(p[:-1]) if p.endswith(".*") else name == p
                for p in role["ids"]
            )
            or module["kind"] not in role["kinds"]
            or not set(module["grants"]) <= set(role["grants"])
            or len(sha) != 64
            or not all(c in "0123456789abcdef" for c in sha)
        ):
            raise ValueError(f"invalid module in seed: {name}")
        ids.add(name)
        entries += module["kind"] == "entry"
        path = directory / "objects" / sha
        if (
            path.is_symlink()
            or path.stat().st_size != module["size"]
            or digest(path) != sha
        ):
            raise ValueError(f"invalid object for {name}")
        expected.add("objects/" + sha)
    if (
        entries != 1
        or any(p.is_symlink() for p in directory.rglob("*"))
        or expected
        != {
            p.relative_to(directory).as_posix()
            for p in directory.rglob("*")
            if p.is_file()
        }
    ):
        raise ValueError("incomplete or unexpected seed files")
    linkage.check(
        platform,
        [json.loads(x["signed"]) for x in release["modules"]],
        [directory / "objects"],
    )
    return expected


def update(
    base, folder, keys, sequence, replacements, *, remove=(), edits=None, objects=()
):
    """Reuse endorsements for every untouched module. No shell input or output."""
    release, modules = read_release(base)
    edits = edits or {}
    if sequence <= release["sequence"]:
        raise ValueError("use a fresh release sequence")
    if (
        set(remove).intersection(replacements)
        or not edits.keys() <= replacements.keys()
    ):
        raise ValueError("conflicting removal or unsigned metadata edit")
    if not replacements and not remove:
        raise ValueError("no changes")
    existing = {name: json.loads(item["signed"]) for name, item in modules.items()}
    next_graph = existing.copy()
    for name in remove:
        del modules[name]
        del next_graph[name]
    for name, path in replacements.items():
        old = json.loads(modules[name]["signed"]) if name in modules else {}
        descriptor = {
            **old,
            "version": max(old.get("version", 0) + 1, sequence),
            **edits.get(name, {}),
        }
        for field in ("id", "project", "platform", "size", "sha256"):
            descriptor.pop(field, None)
        mod = prepare(release["project"], release["platform"], name, path, **descriptor)
        if mod["version"] <= old.get("version", 0):
            raise ValueError("a replacement needs a new version")
        next_graph[name] = mod
    if any(
        record[name]["kind"] != "data"
        for record in (existing, next_graph)
        for name in set(replacements) | set(remove)
        if name in record
    ):
        linkage.check(
            release["platform"],
            next_graph.values(),
            [base.parent / "objects", *objects],
            replacements,
        )
    for name, path in replacements.items():
        mod = next_graph[name]
        if mod["sha256"] != existing.get(name, {}).get("sha256"):
            stage_object(folder, mod, path)
        modules[name] = sign("artifact", mod, keys[mod["publisher"]])
    return issue(
        folder,
        release["project"],
        release["platform"],
        sequence,
        [modules[name] for name in sorted(modules)],
        keys["release"],
    )


def refresh(source, folder, release_keys):
    """Renew only the release envelope of an existing authorized seed."""
    trust = list(trust_chain(source))[-1]
    current = json.loads((source / "release.json").read_bytes())
    document = verify(trust["releases"], "release", current)
    now = int(time.time())
    if trust["expires"] <= now:
        raise ValueError("rotate the expired root first")
    if (
        document["protocol"] != 1
        or document["project"] != trust["project"]
        or not {public(k) for k in release_keys} <= set(trust["releases"]["keys"])
    ):
        raise ValueError("wrong project or release authority")
    # Do not change the sequence, an artifact endorsement or any payload.
    renewed = sign("release", {**document, "expires": now + 30 * 86400}, release_keys)
    verify(trust["releases"], "release", renewed)
    save(folder / "release.json", renewed)


def rotate(base, folder, previous_root_keys, new_root, keys):
    """Retain exact known-good descriptors with fresh endorsements before retiring keys."""
    release, modules = read_release(base)
    if release["project"] != new_root["project"]:
        raise ValueError("wrong recovery project")
    refreshed = []
    for signed in modules.values():
        mod = json.loads(signed["signed"])
        # A publisher which is staying can keep its existing signature.
        role = mod["publisher"]
        refreshed.append(sign("artifact", mod, keys[role]) if role in keys else signed)
    issue(
        folder,
        release["project"],
        release["platform"],
        release["sequence"],
        refreshed,
        keys["release"],
    )
    save(
        folder / "root.json",
        sign("root", new_root, [*previous_root_keys, *keys["root"]]),
    )


def keyring(bindings):
    keys = {}
    for binding in bindings:
        name, path = binding.split("=", 1)
        keys.setdefault(name, []).append(key(path))
    return keys


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--key", action="append", default=[], metavar="ROLE=PEM")
    parser.add_argument("--output", type=Path, required=True)
    commands = parser.add_subparsers(dest="action", required=True)
    seed = commands.add_parser(
        "seed", help="fresh full seed under an unchanged original pin"
    )
    seed.add_argument("source", type=Path)
    seed.add_argument("selection", type=Path)
    seed.add_argument("--rotation", action="append", type=Path, default=[])
    seed.add_argument("--objects", action="append", type=Path, default=[])
    anchor = commands.add_parser("root")
    anchor.add_argument("--project", default="amaterasu.host")
    anchor.add_argument("--version", type=int, default=1)
    anchor.add_argument("--threshold", type=int, default=1)
    patch = commands.add_parser("update")
    patch.add_argument("base", type=Path, help="last selected release.json")
    patch.add_argument("--sequence", type=int, required=True)
    patch.add_argument("--replace", action="append", default=[], metavar="ID=PATH")
    patch.add_argument("--remove", action="append", default=[])
    patch.add_argument("--objects", action="append", type=Path, default=[])
    patch.add_argument(
        "--descriptors", type=Path, help="per-ID contract or capability changes"
    )
    renewal = commands.add_parser(
        "refresh", help="renew the release envelope of a trusted seed"
    )
    renewal.add_argument("source", type=Path)
    rotation = commands.add_parser("rotate")
    rotation.add_argument("base", type=Path)
    rotation.add_argument("next_root", type=Path)
    rotation.add_argument("--previous", action="append", required=True, type=Path)
    args = parser.parse_args()
    if args.action == "seed":
        if args.key:
            parser.error("fresh seed assembly uses only existing endorsements")
        reseed(args.source, args.output, args.selection, args.rotation, args.objects)
        return
    if not args.key:
        parser.error("signing keys are required")
    keys = keyring(args.key)
    if args.action == "root":
        save(
            args.output,
            root(args.project, args.version, keys, threshold=args.threshold),
        )
    elif args.action == "refresh":
        if keys.keys() != {"release"}:
            parser.error("refresh needs only release keys")
        refresh(args.source, args.output, keys["release"])
    elif args.action == "update":
        replacements = {
            name: Path(path)
            for name, path in (item.split("=", 1) for item in args.replace)
        }
        if len(replacements) != len(args.replace):
            parser.error("duplicate replacement")
        update(
            args.base,
            args.output,
            keys,
            args.sequence,
            replacements,
            remove=args.remove,
            objects=args.objects,
            edits=json.loads(args.descriptors.read_bytes())
            if args.descriptors
            else None,
        )
    else:
        rotate(
            args.base,
            args.output,
            [key(path) for path in args.previous],
            json.loads(args.next_root.read_bytes()),
            keys,
        )


if __name__ == "__main__":
    main()
