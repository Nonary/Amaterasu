"""Check the *mixed* selection on the producer without loading its code.

A compiler fingerprint alone cannot detect added imports, removed exports or
feature unification in dependencies. The OS loader is the last check at trial
startup. This check also visits optional project libraries before endorsement.
"""

import hashlib
import re
import subprocess
from functools import lru_cache
from pathlib import Path


def tool(*command):
    return subprocess.check_output(command, text=True, errors="replace")


def pe(path):
    table = tool("llvm-readobj", "--coff-imports", "--coff-exports", path)
    if "Format: COFF-x86-64" not in table:
        raise ValueError(f"expected an x64 Windows image: {path}")
    providers = {}
    for table_entry in re.findall(r"(?ms)^Import \{(.*?)^\}", table):
        name = re.search(r"(?m)^  Name: (.*)$", table_entry)[1].strip().lower()
        providers.setdefault(name, set()).update(
            re.findall(r"(?m)^  Symbol: (.*) \(\d+\)", table_entry)
        )
    exports = set()
    for record in re.findall(r"(?ms)^Export \{(.*?)^\}", table):
        name = re.search(r"(?m)^  Name: (.*)$", record)
        if name:
            exports.add(name[1].strip())
    return exports, providers


def elf(path):
    header = tool("readelf", "-Whd", path)
    if "ELF64" not in header or "X86-64" not in header or "DYN (" not in header:
        raise ValueError(f"expected an x64 ELF shared object: {path}")
    providers = {
        name: set()
        for name in re.findall(r"\(NEEDED\)\s+Shared library: \[([^]]+)]", header)
    }
    # ELF references are resolved in the process scope. Check project
    # symbols against the selected libraries. System graphics, codec and
    # C dependencies are separately qualified on the target operating system.
    imports = set()
    exports = set()
    for row in tool("nm", "-D", "-P", path).splitlines():
        symbol, kind, *_ = row.split()
        symbol = symbol.partition("@")[0]
        if kind == "U":
            if symbol.startswith(
                ("_R", "__rust", "rust_", "sqlite3_", "aws_lc_")
            ) or re.fullmatch(r"_ZN.*17h[a-f0-9]{16}E", symbol):
                imports.add(symbol)
        elif kind not in ("w", "v"):
            exports.add(symbol)
    providers[None] = imports
    return exports, providers


@lru_cache(maxsize=256)
def symbols(platform, path, sha256):
    with path.open("rb") as src:
        if hashlib.file_digest(src, "sha256").hexdigest() != sha256:
            raise ValueError(f"the native object changed: {path}")
    return {"x86_64-windows": pe, "x86_64-linux": elf}[platform](path)


def check(platform, modules, objects, replacements=None):
    """Resolve content by digest, including modules left on the old release."""
    replacements = replacements or {}
    images = {}
    for descriptor in modules:
        if descriptor["kind"] == "data":
            continue
        name = descriptor["file"]
        if platform == "x86_64-windows":
            name = name.lower()
        if name in images:
            raise ValueError("duplicate native image")
        identity = descriptor["id"]
        sha = descriptor["sha256"]
        if not re.fullmatch("[0-9a-f]{64}", sha):
            raise ValueError(f"invalid object name for {identity}")
        path = replacements.get(identity)
        if path is None:
            path = next(
                (Path(root) / sha for root in objects if (Path(root) / sha).is_file()),
                None,
            )
        if path is None:
            raise ValueError(f"supply the object archive for {identity} with --objects")
        exports, imports = symbols(platform, Path(path).resolve(), sha)
        if descriptor["kind"] == "entry" and "amaterasu_start_v1" not in exports:
            raise ValueError(f"missing shell entry in {identity}")
        images[name] = (
            identity,
            exports,
            imports,
            {req["from"] for req in descriptor.get("requires", [])},
        )
    all_exports = set().union(*(record[1] for record in images.values()))
    for name, (identity, _, imports, required) in images.items():
        for provider, needed in imports.items():
            if provider is None:
                exports = all_exports
            elif provider in images:
                target, exports, _, _ = images[provider]
                if target not in required:
                    raise ValueError(
                        f"{identity} needs a signed dependency on {target}"
                    )
            elif provider.startswith(
                (
                    "amaterasu_",
                    "vibeshine",
                    "streaming_",
                    "libamaterasu_",
                    "libvibeshine",
                    "libstreaming_",
                    "libstd-",
                    "std-",
                    "libaws_lc_",
                    "aws_lc_",
                )
            ):
                raise ValueError(
                    f"{identity} requires missing project library {provider}"
                )
            else:
                continue
            missing = needed - exports
            if missing:
                raise ValueError(
                    f"{name} has {len(missing)} unresolved imports from {provider or 'the selected libraries'} including {min(missing)[:160]}"
                )
    return len(images)
