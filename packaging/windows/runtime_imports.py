"""Complete a host ZIP from an explicit, reviewed Windows x64 runtime lock."""

from hashlib import sha256
import re
import subprocess

NOTICE = "licenses/Runtime-NOTICES.txt"
DLL = re.compile(r"(?!(?:con|prn|aux|nul|com[0-9]|lpt[0-9])\.)[a-z0-9][a-z0-9+._-]*\.dll")


def read_lock(path):
    digests = {}
    for line in path.read_text(encoding="ascii").splitlines():
        digest, _, name = line.partition("  ")
        if (not re.fullmatch("[0-9a-f]{64}", digest)
                or not (name == NOTICE or DLL.fullmatch(name))
                or name in digests):
            raise ValueError(f"invalid or duplicate runtime lock entry: {line!r}")
        digests[name] = digest
    if NOTICE not in digests:
        raise ValueError(f"missing runtime lock entry for {NOTICE}")
    return digests


def imports(objdump, path):
    output = subprocess.check_output([objdump, "-p", path.resolve(strict=True)],
                                     timeout=60, text=True, errors="replace")
    if "file format pei-x86-64" not in output:
        raise ValueError(f"expected x64 PE: {path}")
    names = re.findall(r"^\s*DLL Name:[ \t]*(.*?)\s*$", output, re.MULTILINE)
    if not names:
        raise ValueError(f"no PE imports found: {path}")
    return [name.lower() for name in names]


def complete_runtime(files, runtime, lock, objdump, system):
    """Add only referenced locked DLLs beside their executable, never search PATH."""
    runtime = runtime.resolve(strict=True)
    objdump = objdump.resolve(strict=True)
    digests = read_lock(lock)
    checked = {}

    def verify(name):
        if name in checked:
            return checked[name]
        if name not in digests:
            raise ValueError(f"unapproved runtime dependency: {name}")
        path = runtime / name
        if not path.is_file() or path.resolve() != path or not path.stat().st_size:
            raise ValueError(f"missing, empty or linked runtime input: {path}")
        if sha256(path.read_bytes()).hexdigest() != digests[name]:
            raise ValueError(f"runtime digest mismatch: {name}")
        checked[name] = path
        return path

    files[NOTICE] = verify(NOTICE)
    queue = [name for name in files if name.lower().endswith((".exe", ".dll", ".addon64"))]
    for name in queue:
        if DLL.fullmatch(name):
            files[name] = verify(name)
    seen = set()
    while queue:
        image = queue.pop()
        if image in seen:
            continue
        seen.add(image)
        for name in imports(objdump, files[image]):
            if not DLL.fullmatch(name):
                raise ValueError(f"invalid import in {image}: {name!r}")
            if name.startswith(("api-ms-", "ext-ms-")) or (system / name).is_file():
                continue
            # The sandbox stages the peer image alone. Neither that worker nor
            # injected game helpers inherit the host executable's DLL directory.
            if "/" in image:
                raise ValueError(f"{image} needs a non-system DLL: {name}")
            if name not in files:
                files[name] = verify(name)
                queue.append(name)
    stale = sorted(digests.keys() - checked.keys())
    if stale:
        raise ValueError(f"unused runtime lock entries: {stale}")
    return len(seen)
