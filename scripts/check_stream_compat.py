"""Exercise the standalone receiver against the host's actual video packetizers on Linux."""

import argparse
import json
import os
import shutil
from pathlib import Path
import subprocess
import tempfile

HOST = Path(__file__).resolve().parents[1]
RUNTIME = HOST / "sdk/host-runtime"
TESTS = [
    "pyrowave_streaming_selects_v3_from_real_describe_and_serverinfo_bits",
    "pyrowave_streaming_receives_native_and_repairs_foundation_groups",
    "moonlight_recovers_a_lost_pyrowave_critical_packet",
    "moonlight_recovers_pyrowave_with_capture_timing",
    "moonlight_reassembles_pyrowave_with_detail_loss_and_length_framing",
]


def library(source):
    result = subprocess.run(
        ["cargo", "build", "--locked", "--offline", "--message-format=json", "--lib",
         "--manifest-path", source / "Cargo.toml"],
        cwd=source, text=True, stdout=subprocess.PIPE, check=True,
    )
    for line in result.stdout.splitlines():
        msg = json.loads(line)
        if msg.get("target", {}).get("name") == "streaming_compat":
            for filename in msg.get("filenames", []):
                if filename.endswith(".a"):
                    return filename
    raise RuntimeError("Cargo did not produce the streaming-compat static library")


def check(source, tmp, standard, pyro_dir, foundation_src, pyrolight_src):
    oracle = tmp / "receiver"
    extra = []
    if pyro_dir:
        extra = ["-DCHECK_PYRO_PIXELS", "-I", source.parents[1] / "modules/client/pyro",
                 pyro_dir / "libstreaming_client_pyro.a", "-lstdc++", "-lSDL2"]
    if pyrolight_src:
        extra.extend(["-DCHECK_PYROLIGHT", "-I", pyrolight_src])
    if foundation_src:
        extra.extend(["-DCHECK_FOUNDATION", "-I", foundation_src,
                      foundation_src / "PyrowaveProtocol.c"])
    subprocess.run(
        ["cc", "-std=c11", "-Wall", "-Wextra", "-Werror", "-I", HOST / "sdk/client/include",
         RUNTIME / "crates/core/tests/stream_compat_oracle.c", library(source), *extra,
         "-lm", "-ldl", "-lpthread", "-o", oracle],
        cwd=HOST, check=True,
    )
    env = dict(os.environ, VIBESHINE_TEST_PYROWAVE_ORACLE=str(oracle))
    tests = TESTS.copy()
    if pyro_dir:
        env["VIBESHINE_TEST_PYROWAVE_FRAMES"] = str(tmp)
        tests.append("pyrowave_streaming_decodes_packetized_codec_fixtures")
        for profile in range(4):
            subprocess.run([pyro_dir / "fixture", str(profile >> 1), str(profile & 1),
                            tmp / f"picture{profile}"], check=True, timeout=90)
    if standard:
        env["VIBESHINE_TEST_MOONLIGHT_ORACLE"] = str(oracle)
        for codec, encoder, fmt, extra in [
            ("H264", "libx264", "h264", ["-bsf:v", "filter_units=remove_types=6"]),
            ("HEVC", "libx265", "hevc", ["-x265-params", "pools=1:info=0:log-level=error"]),
            ("AV1", "libaom-av1", "obu", ["-cpu-used", "8"]),
        ]:
            path = tmp / codec
            subprocess.run(
                ["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i",
                 "testsrc2=size=192x108:rate=1", "-frames:v", "1", "-c:v", encoder,
                 "-threads", "2", *extra, "-f", fmt, path],
                check=True,
            )
            env[f"VIBESHINE_TEST_MOONLIGHT_{codec}"] = str(path)
            name = "video" if codec == "H264" else codec.lower()
            tests.append(f"moonlight_recovers_a_lost_{name}_datagram_and_decoder_reconstructs_the_picture")
    helper = shutil.which("codex-project-build")
    cargo = [helper, "cargo"] if helper else ["cargo"]
    run = subprocess.run(
        [*cargo, "test", "--offline", "--locked", "--manifest-path", RUNTIME / "Cargo.toml",
         "-p", "streaming-host-core", "--lib", "--", "--include-ignored", *tests],
        env=env, cwd=HOST, text=True, stdout=subprocess.PIPE,
    )
    print(run.stdout, end="")
    run.check_returncode()
    for name in tests:
        if f"::{name} ... ok" not in run.stdout:
            raise RuntimeError(f"Missing successful result for {name}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--library", type=Path, default=HOST / "sdk/runtime/streaming")
    parser.add_argument("--standard", action="store_true", help="also verify H.264, HEVC and AV1 via FFmpeg")
    parser.add_argument("--pyrowave-dir", type=Path, help="the client native build with fixture and libstreaming_client_pyro.a for reference pixel checks")
    parser.add_argument("--foundation-src", type=Path, help="also parse V3 packets with the Foundation client's unmodified PyrowaveProtocol.c")
    parser.add_argument("--pyrolight-src", type=Path, help="also negotiate V3 offers with Pyrolight's unmodified PyroWave.h")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="stream-compat-") as directory:
        check(args.library.resolve(), Path(directory), args.standard, args.pyrowave_dir.resolve() if args.pyrowave_dir else None,
              args.foundation_src.resolve() if args.foundation_src else None,
              args.pyrolight_src.resolve() if args.pyrolight_src else None)
