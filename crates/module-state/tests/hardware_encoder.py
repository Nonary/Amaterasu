"""Run the signed hardware test worker through the operator CLI as a regular user."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("host", type=Path)
parser.add_argument("nodes", nargs="*")
parser.add_argument("--software-only", action="store_true", help="verify the signed fallback without a GPU")
args = parser.parse_args()
if os.geteuid() == 0:
    parser.error("run as the worker user")
if bool(args.nodes) == args.software_only:
    parser.error("supply render nodes or --software-only")
broker = args.host.resolve(strict=True)
fixture = Path(__file__).parent / "fixtures" / "hardware_encoder.c"
with tempfile.TemporaryDirectory() as temp:
    def run(*args, **kwargs):
        return subprocess.run(args, cwd=temp, check=True, **kwargs)

    run("cc", fixture, "-o", "encoder", "-lavcodec", "-lavutil")
    run("openssl", "genpkey", "-algorithm", "ED25519", "-out", "key")
    run("openssl", "pkey", "-in", "key", "-pubout", "-out", "pub")
    package = dict(id="test.encoder", pinned_key="pub", signature="sig", executable="encoder")
    unsigned = run(broker, "signing-input", package["id"], "encoder", capture_output=True).stdout
    Path(temp, "message").write_bytes(unsigned)
    run("openssl", "pkeyutl", "-sign", "-rawin", "-inkey", "key", "-in", "message", "-out", "sig")
    dynamic = run("readelf", "-dW", "encoder", capture_output=True, text=True).stdout
    libraries = re.findall(r"\(NEEDED\).*?\[(libav[^\]]+)\]", dynamic)
    for node in [*args.nodes, "/dev/dri/renderD9999"]:
        media = dict(encoder=dict(render_node=node, libraries=libraries))
        Path(temp, "session.json").write_text(json.dumps(dict(providers=[], consumers=[
            dict(package=package, grants=[], media=media)])))
        log_dir = Path(temp, "state.db.logs")
        offsets = {path.name: path.stat().st_size for path in log_dir.glob("log-*.jsonl")}
        result = subprocess.run([broker, "run-interfaces", "state.db", "session.json"],
                                cwd=temp, timeout=30, capture_output=True, text=True)
        fallback = node == "/dev/dri/renderD9999"
        records = []
        for path in sorted(log_dir.glob("log-*.jsonl")):
            with path.open("rb") as log:
                log.seek(offsets.get(path.name, 0))
                records.extend(json.loads(line) for line in log if line.strip())
        assert result.returncode == 0, (node, result.stderr, records)
        assert any(record.get("message") == "The host acknowledged the encoder test completion"
                   for record in records), records
        assert any(record.get("operation") == "encoder.test.fallback" for record in records) == fallback, records
        assert any(record.get("operation") == "encoder.provision" for record in records) == fallback, records
        backend = "software fallback" if fallback else node
        print(f"{backend}: signed non-root worker encoded and decoded a 256x256 H.264 frame", flush=True)
