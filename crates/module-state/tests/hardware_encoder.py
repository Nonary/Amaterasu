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
parser.add_argument("--reviewed", action="store_true", help="review and revoke a signed v2 encoder grant")
parser.add_argument("--split-gpu", action="store_true",
                    help="approve the GPU separately from the encoder libraries")
args = parser.parse_args()
if args.split_gpu and not args.reviewed:
    parser.error("--split-gpu requires --reviewed")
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
    if args.reviewed:
        operation = dict(interface="streaming.worker", major=1, operation="encoder")
        gpu = dict(operation, operation="gpu")
        privileges = dict(level="user", required=[operation], optional=[gpu] if args.split_gpu else [])
        Path(temp, "manifest").write_text(json.dumps(dict(
            version=2, drivers=[], privileges=privileges)))
        run(broker, "package-worker", "encoder", "manifest", "./encoder.worker")
        package["executable"] = "encoder.worker"
    unsigned = run(broker, "signing-input", package["id"], package["executable"], capture_output=True).stdout
    Path(temp, "message").write_bytes(unsigned)
    run("openssl", "pkeyutl", "-sign", "-rawin", "-inkey", "key", "-in", "message", "-out", "sig")
    dynamic = run("readelf", "-dW", "encoder", capture_output=True, text=True).stdout
    libraries = re.findall(r"\(NEEDED\).*?\[(libav[^\]]+)\]", dynamic)
    # Withhold GPU approval on the same working hardware after revocation.
    # In the combined mode an unavailable device exercises software fallback.
    repeat = args.split_gpu and bool(args.nodes)
    last_node = args.nodes[0] if repeat else "/dev/dri/renderD9999"
    for index, node in enumerate([*args.nodes, last_node]):
        media = dict(encoder=dict(render_node=node, libraries=libraries))
        fallback = index == len(args.nodes)
        if args.split_gpu:
            media = dict(encoder=dict(libraries=libraries), gpu=node)
        Path(temp, "session.json").write_text(json.dumps(dict(providers=[], consumers=[
            dict(package=package, grants=[], media=media)])))
        if args.reviewed:
            optional = [gpu] if args.split_gpu and not fallback else []

            def decide(review, action):
                decision = {key: review[key] for key in ("owner", "artifact", "scope", "revision")}
                Path(temp, "decision").write_text(json.dumps(dict(
                    decision, action=action, optional=optional if action == "approve" else [])))
                return json.loads(run(broker, "decide-permissions", "state.db", "decision",
                                      capture_output=True).stdout)

            def refused():
                result = subprocess.run([broker, "run-interfaces", "state.db", "session.json"],
                                        cwd=temp, timeout=30, capture_output=True)
                assert result.returncode != 0 and b"worker" in result.stderr

            pending, = json.loads(run(broker, "review-interfaces", "state.db", "session.json",
                                      capture_output=True).stdout)
            assert pending["status"] == ("revoked" if repeat and fallback else "pending")
            assert pending["available"] == ([operation, gpu] if args.split_gpu else [operation])
            assert node in pending["scope"]
            refused()
            approved = decide(pending, "approve")
            assert approved["approved"] == [operation, *optional]
            # Approval of the diagnostic worker must never authorize playback.
            Path(temp, "playback.json").write_text(json.dumps(dict(package=package, media=media)))
            playback = json.loads(run(broker, "review-encoder", "state.db", "playback.json",
                                      capture_output=True).stdout)
            assert playback["artifact"] == approved["artifact"] and playback["owner"] == approved["owner"]
            assert playback["scope"].startswith("playback video encoder") and node in playback["scope"]
            assert playback["status"] == "pending" and playback["approved"] == []
        log_dir = Path(temp, "state.db.logs")
        offsets = {path.name: path.stat().st_size for path in log_dir.glob("log-*.jsonl")}
        result = subprocess.run([broker, "run-interfaces", "state.db", "session.json"],
                                cwd=temp, timeout=30, capture_output=True, text=True)
        records = []
        for path in sorted(log_dir.glob("log-*.jsonl")):
            with path.open("rb") as log:
                log.seek(offsets.get(path.name, 0))
                records.extend(json.loads(line) for line in log if line.strip())
        assert result.returncode == 0, (node, result.stderr, records)
        assert any(record.get("message") == "The host acknowledged the encoder test completion"
                   for record in records), records
        assert any(record.get("operation") == "encoder.test.fallback" for record in records) == fallback, records
        assert any(record.get("operation") == "encoder.provision" for record in records) == (fallback and not args.split_gpu), records
        if args.reviewed:
            assert decide(approved, "revoke")["status"] == "revoked"
            refused()
        backend = "software fallback" if fallback else node
        print(f"{backend}: signed non-root worker encoded and decoded a 256x256 H.264 frame", flush=True)
