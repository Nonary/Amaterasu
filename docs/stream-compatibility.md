# GameStream and PyroWave compatibility

Select PyroWave in a client that already decodes it. Keep the client's pairing, launch, transport and decoder. V3 accepts existing protocols directly, without requiring a particular SDK or a common-c patch. Ordinary GameStream clients continue to use H.264, HEVC or AV1.

## What V3 accepts

The [host](../crates/vibeshine-core/src/moonlight/negotiation.rs) advertises only encoder profiles that passed preflight. Check both `ServerCodecModeSupport` and the current launch's RTSP DESCRIBE. Payload 99 and bitstream `186f0393` identify the shared family. The SDP profile list gives the exact chroma and depth combinations. HTTP bits 23 through 26 cover the original layout. Bits 27 through 30 mirror it when 8-bit 4:2:0 is available. The base bit distinguishes this layout from older forks.

| Client sends in ANNOUNCE | V3 sends on the video channel |
| --- | --- |
| Format 3, 16 or 100 with `pyrowaveFeatures` bit 0 or `pyrowaveAdaptiveFec` present, including zero | Records with a protected prefix and packet boundary flags |
| Format 3 without a framing signal | Legacy little-endian packet count and packet lengths |
| Format 16 or 100 without a record request, or format 3 with `x-ss-pyrowave.version:1` | Complete native bitstream in GameStream packets |
| Format 64 for 8-bit 4:2:0 | Complete native bitstream, as used by Hestia |
| Format 65536 with the matching Foundation 2/2/3 capability exchange | PYRF packets for SDR or HDR10 4:2:0 with one XOR repair packet per group of up to 16 data packets |

The format field is `x-nv-vqos[0].bitStreamFormat`. The record fields use the `x-ss-video[0].` prefix. Clients may echo the advertised bitstream and `record-framed` or `native-wire-v1` dialect. V3 uses at most four outer FEC blocks. Video capture timestamps require an explicit `x-ml-video.captureTiming:1` answer and the extended GameStream frame header.

Two clients can send the same unmarked format 3 request while expecting different bytes. V3 preserves the original packet list in this case. A raw-only client needs an existing version or format signal. V3 does not infer framing from color, bitrate or a client name. V3 also leaves overlapping codec bits clear when advertising them would claim an unverified profile. A client that requires one of those bits may decline PyroWave. Stock clients without a PyroWave decoder need a standard codec.

## Verify locally on Linux

From an Amaterasu checkout with the SDK submodule initialized, run `python3 scripts/check_stream_compat.py --standard`. The test compiles against Amaterasu’s pinned `sdk/client/include/stream_compat.h` and links the receiver library from the same SDK revision. The [test receiver](../crates/vibeshine-core/tests/stream_compat_oracle.c) exercises SDK negotiation and reassembly against V3. It checks native bytes, legacy packets, record loss, capture timing and PYRF repair. The standard checks decode H.264, HEVC and AV1 with FFmpeg after dropping a packet.

The following independent checks are optional. Their source trees and binaries are test inputs only.

* `--pyrolight-src DIR` uses the unmodified [Pyrolight negotiation headers](https://github.com/karsyboy/moonlight-common-c/tree/cc80b4f1994831d3c96f899f446f9af268315adf/src) in DIR against V3's real offers for all four profiles.
* `--foundation-src DIR` checks the inner packets with the [Foundation parser](https://github.com/qiin2333/moonlight-common-c/tree/819c721657926e961f74af957fce734c06d0a695/src) in DIR.
* `--pyrowave-dir DIR` uses the client’s native build directory containing `fixture` and `libstreaming_client_pyro.a`. A Vulkan encoder generates a known image. The V3 packetizer and SDK receiver carry it to the decoder, then the test checks luma and chroma samples. This covers 14 profile and framing combinations.

These checks run locally without pairing or connecting to a live desktop.
