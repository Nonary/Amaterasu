# Encoder backends

The built-in encoders follow the backend order and negotiated video settings in
Vibeshine Canary revision `b8e976613424391de207a79cc8dc6685f312682f`.
The host selects from the approved provider registry and probes the requested
codec, format and adapter before opening a session. [Encoder SDK](https://github.com/Nonary/Streaming-SDK/blob/main/host/src/encoder.rs) · [Lifecycle rules](network-lifecycle.md#when-does-a-reason-justify-blocking)

| Platform | Built-in routes |
| --- | --- |
| Linux | Native CUDA NVENC, FFmpeg NVENC, Vulkan Video, VA-API, and the optional PyroWave provider |
| Windows | Native NVENC, Quick Sync, native AMD AMF, FFmpeg AMF, Media Foundation, and the optional PyroWave provider |
| macOS | FFmpeg VideoToolbox, including native Core Video input |
| FreeBSD | FFmpeg NVIDIA, Vulkan Video and VA-API routes exposed by the build and installed drivers |
| All | FFmpeg x264 and x265. Windows x64 Core enables the SVT-AV1 provider when the linked FFmpeg supplies it. Other builds can opt in with `streaming-host-encode/software-av1`. |

Build the FFmpeg routes against development packages for `libavcodec`,
`libavutil` and `libswscale`, with their pkg-config metadata on the build path.
The installed FFmpeg must have the requested codec and hardware wrapper
enabled. The Linux FFmpeg NVENC GPU path also uses the `ffnvcodec` development
headers, packaged as `libffmpeg-nvenc-dev` on Ubuntu. Native NVENC and AMF load
the installed vendor runtime. PyroWave has its own pinned native build and
runtime library setting. [PyroWave setup](../sdk/modules/host/encode-pyrowave/README.md)

The host applies the committed `encoder` preference and provider tuning when a
session starts. An approved provider registered before the built-ins can
supply the same codec and input contract, including when it uses a backend
name also used by the built-ins. On Linux a signed worker uses the approved
device and library grants through the existing sandbox. Windows x64 offers a separate signed CPU-only encoder route. [Signed worker configuration](plugin-interfaces.md#run-a-signed-encoder)

### Optional User processing

Set [a reviewed frame plan](session-hooks.md#offer-a-cosmetic-frame-plan) to enable a bounded RGB effect. The off path installs no pixel hook. Linux and Windows can handle packed SDR CPU input. Linux DMA-BUF processing uses the existing conversion on native NVENC, legacy NVENC, FFmpeg software and BT.709 PyroWave. No new full-frame transfer is needed for the effect on these accelerated paths. HDR, BT.2020, native Windows textures and unqualified routes bypass it. Candidate-specific tuning is removed before an external GPU worker sees the configuration. A compatible built-in fallback can still use the original plan.

[Encoder hints](session-hooks.md#offer-encoder-hints-and-observe-capture) need separate User authority. CPU libx264 can apply approved quality regions. Encoders that do not support them keep their existing output.

[Signed playback](plugin-interfaces.md#enable-playback) is opt-in on Linux and Windows x64 through `VIBESHINE_ENCODER_PROVIDER`. On Windows use an explicit qualified backend in an eligible unprivileged desktop session. Keep [startup, steady-state timing and recovery measurements](plugin-performance.md) separate.

The host tracks at most 256 accepted frames awaiting output. Providers report
whether output is due without another accepted input; lookahead encoders keep
the watchdog idle while they are filling that window. The SDK defaults this
hint to false for compatibility, so immediate-output providers opt in. Older
signed workers cannot report the hint and use the host-cap and drain deadlines.
Once output is due, the host queue is full, or draining is active, two seconds
without output interrupts the current operation. The host can qualify a fresh
instance of the same backend if it is the only route. A repeated timeout leaves
the route unverified. A failed readiness query disables only that optional hint.

A positive saved `max_bitrate` in kilobits per second limits the payload rate
when the built-in FFmpeg route opens. Native encoders and PyroWave open at
their negotiated rates. The host uses the saved session ceiling to limit
bitrate changes before applying them in place or reopening an encoder.
PyroWave receives the resulting video wire allowance with its negotiated peer
limits still in effect. Zero leaves the ceiling disabled.

### macOS desktop capture

On macOS 12.3 or newer, run `vibeshine-core encode-check DATABASE --codec h264`
from a host with Screen Recording access. The command uses ScreenCaptureKit
on the main display and passes retained NV12 frames to VideoToolbox. It
reports the keyframe without writing a picture unless you specify `--output`.
It does not request permission. Use `--synthetic` to test encoding without
accessing the desktop.

An embedded host can pin another display or supply its own source. Pass its
registered `DesktopCapture` to `check_macos_desktop` to check the selected
provider and decorators together. See [capture plugins](capture-plugins.md)
for registration and native tests.

### Windows desktop capture

On Windows x64, Moonlight tries Windows Graphics Capture and Desktop Duplication
with owned D3D11 frames from the selected monitor. Staging readback and an
independent GDI provider cover CPU input. GDI can scale to the client's dimensions
with letterboxing while keeping the physical monitor at its current mode.
Admission checks a coded picture from the selected output before acknowledging
PLAY. The host offers HEVC and AV1 only after the configured encoder qualifies
the profile. HDR needs an independently verified active monitor state, an FP16
scRGB capture and a compatible ten-bit PQ encode. For native SDR pixel checks,
compare decoded values in the stream's declared transfer function.

Run `vibeshine-core encode-check DATABASE --codec h264 --output frame.h264`
from a presenting Windows desktop. The result names `captureBackend` and
`backend` and reports the coded dimensions. Decode the output independently
with FFmpeg. Use `--synthetic` to check the encoder without opening a display.

To check the host's [capture plugins](capture-plugins.md), pass the same
`DesktopCapture` handle used for PLAY to `check_windows_desktop_with_capture`.
The replacement remains selected when the host tries a different capture route.
#### Windows capture recovery

Automatic selection and `capture=wgc` prefer Windows Graphics Capture.
`capture=ddx` prefers DXGI Desktop Duplication. During playback, replacements
keep the pinned output, CPU or GPU input and HDR mode. The current provider
continues during a preference check until its replacement delivers a matching
picture. The host retries the preferred route after five seconds on a fallback.

Desktop switches temporarily select DXGI. Windows must grant the host access
to the input desktop. If access is denied, video pauses and the host retries
without changing the account, monitor or desktop permissions. After the desktop
returns, DXGI has a three-second grace period. A confirmed screen saver triggers
one temporary DXGI attempt and dismissal refreshes capture even if the previous
provider kept delivering frames.

A blocked request or two seconds without even an idle refresh retires the
worker. A static desktop normally repeats the last picture once a second.
When only repeats arrive, the host checks for two advancing pictures from
the alternate provider before switching. A fresh update from the current
provider cancels this check.

To exercise both directions, build the [Moonlight receiver](../sdk/host-runtime/crates/core/tests/windows_moonlight_codec_oracle.c)
with `VIBESHINE_TEST_RECOVERY` defined and link Moonlight Common C, ENet,
libavcodec and libavutil. Set `VIBESHINE_TEST_RECOVERY_ORACLE` to that executable.
Run the following test alone in a presenting Windows session with a moving
window on the primary monitor. The test receiver decodes H.264 in memory.

```powershell
cargo test --locked --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-core --lib windows_capture_stall_recovers_while_moonlight_keeps_decoding -- --ignored --nocapture --test-threads=1
```

Check the session log for each starting provider, the temporary provider and
restoration. The receiver checks decode progress across both changes. The
separate `live_recovery_uses_real_providers_for_injected_desktop_changes_and_stalls`
test supplies desktop observations without locking the workstation.

### Windows adapter selection

A capture-supplied adapter identity takes precedence. Otherwise, Core resolves
the saved `adapter_pnp_id` against current Windows Plug and Play instance IDs.
If the saved PnP field is empty, `adapter_name` accepts an explicit DXGI LUID or
an exact description that uniquely identifies an adapter in the inventory.
With both preferences empty, providers retain their normal automatic selection.

A saved identity that cannot resolve excludes hardware and native-frame routes
from the host's assessment. The host can still audit and select a compatible
software encoder for CPU frames when the requested backend permits it. An
incomplete adapter inventory leaves admission unresolved if no eligible route
opens.

### Windows NVIDIA settings outside the encoder

The following preferences stay in Core State. Canary applies them at Windows
startup or during display capture, before frames reach an encoder. The SDK
session receives codec controls such as preset, multipass, adaptive
quantization, split encoding, CAVLC, and VBV adjustment.

| Preference | Canary owner and effect |
| --- | --- |
| `nvenc_latency_over_power` | Trusted startup and stream initialization set `PREFERRED_PSTATE` to prefer maximum performance in the NVIDIA DRS application profile for `sunshine.exe`. Disabling it deletes that application's override. |
| `nvenc_realtime_hags` | DXGI capture queries HAGS on the selected adapter's LUID. The capture owner leases the realtime process GPU scheduling class, or high for an NVIDIA adapter with HAGS enabled when this preference is disabled. The last capture owner restores the previous process class. |
| `nvenc_opengl_vulkan_on_dxgi` | Trusted startup and stream initialization can set `OGL_CPL_PREFER_DXPRESENT` in the NVIDIA DRS base profile. Canary writes an undo record before saving that system-wide presentation preference and restores the owned value on shutdown or recovery. |

These behaviors require the Windows startup and capture owners. A direct SDK
caller passing one of these preferences to native Windows NVENC receives a
scoped advisory. The provider uses the existing driver and process settings.

Use `force_video_header_replace` to request explicit H.264 or HEVC header
correction. FFmpeg routes also correct missing or invalid negotiated color
signaling automatically. For live RTX HDR updates, the trusted session calls
`EncoderModule::refresh_rtx_hdr` with the captured application's eligibility.
The eligibility gate and effective values travel through SDK control without
changing the negotiated codec or output color space.
`RtxHdrSettings::mastering_metadata` gives the transport the corresponding
HDR10 mastering and light levels for synthesized SDR input. A transport that
signals PyroWave HDR metadata separately can use the same values as the
encoder. Native HDR input keeps its capture metadata.

Before offering PyroWave to a peer, the trusted session reads
`EncoderModule::pyrowave_policy` for the saved enable setting and critical FEC
percentage. The encoder receives the resulting wire budget and framing through
the typed `PyroWaveConfig` for that session.

The Linux and Windows Moonlight adapters probe PyroWave 8-bit and 10-bit
4:2:0 and 4:4:4 independently. Each 10-bit capability requires both SDR and
PQ support. Windows probes D3D11 BGRA8 for SDR and FP16 scRGB for conversion
to PQ. Linux also qualifies the actual captured DMA-BUF before PLAY.

A 10-bit format alone does not establish HDR. The captured output determines
whether the encoder and client use SDR or PQ. Native PQ metadata travels over
the encrypted control channel. When requested HDR cannot be prepared and the
session can use SDR, the adapter warns before trying the SDR route.

The paired client can calibrate its total PyroWave wire allowance through the
host's bounded HTTPS/UDP probe. The probe uses the authenticated peer's address,
cannot start during a stream, and is cancelled when a launch starts. The client performs its own GPU
format measurements; network calibration does not measure host encoding speed
or establish gameplay smoothness.

## Qualification

Run `vibeshine-core encode-check DATABASE --synthetic --output frame.h264`
and decode the resulting frame with FFmpeg. Select HEVC with `--codec hevc`
and write to a file with a `.hevc` extension. For Linux Virtual Screen input,
run the check against a presenting output leased to the core account, with the
capture broker running.

Use `--codec pyrowave` with the pinned PyroWave native library to exercise its
length-prefixed output and report the frame's wire-budget metadata. The
PyroWave provider tests decode this codec with the native library.

Local qualification covered software H.264 and HEVC, including an H.264
round trip through a signed Linux worker. A separate nonroot signed worker
encoded real DMA-BUFs on a granted NVIDIA render node. It received acquire
fences and CRTC gamma over the private SDK channel. NVIDIA and Intel source
buffers both produced decodable H.264 SDR and 10-bit PQ HEVC with the
original sequence and timestamp. Both HEVC cases selected the OpenGL P010
renderer and independently decoded to the same calibrated samples. The worker
used the existing `libdrm.so.2` and `libnvidia-eglcore.so` library grants on the
test host for EGL discovery. Its H.264 and HEVC admission probes also encoded
real EGL-exported DMA-BUFs on the selected device while GBM was absent from
the worker.

Native NVENC probes a DMA-BUF request by submitting an acquire-fenced
offscreen buffer from the selected DRM render node and checking the returned
keyframe, codec headers, sequence and timestamp. If the device cannot supply
the probe buffer, the result stays untested. The probe leaves presenting
outputs untouched. The signed NVIDIA worker qualified both H.264 and HEVC
with its existing EGL and CUDA grants.
On Linux, native NVIDIA encoding also produced decodable AV1 in 8 and 10 bits.
A synthetic DMA-BUF fixture exercised GPU-only EGL/CUDA conversion on NVIDIA
and Intel-to-NVIDIA with acquire fences. Independent decoding verified SDR
H.264 and PQ HEVC at 4:2:0 and 4:4:4, including color, timing and letterbox.
An injected interop failure exercised the CPU staging fallback and its SDK
warning. FFmpeg NVENC and Vulkan Video on NVIDIA and VA-API on Intel produced
decodable H.264. The explicit FFmpeg NVENC route used FFmpeg-owned CUDA
surfaces to encode SDR H.264 and 10-bit PQ HEVC both from NVIDIA memory and
from an Intel DMA-BUF. With the pinned PyroWave library, NVIDIA and Intel both
encoded acquired DMA-BUF frames and produced independently decoded output.

Linux FFmpeg hardware admission probes submit a real acquire-fenced DMA-BUF
from the opened encoder's device and decode the resulting keyframe at the
negotiated dimensions, color and depth. The probe rejects decoder errors and
concealed output. Legacy NVENC uses the borrowed CUDA device. Vulkan uses the
DRM identity reported by the selected physical device. VA-API binds to the
configured DRM node or worker grant. With neither supplied, it checks Canary's
default, the first connected physical card with a sibling render node, or
`/dev/dri/renderD128` when no such card is present. If that node is unavailable,
it checks the remaining accessible render nodes in minor-number order.
Qualification verifies the opened DRM descriptor. On the test host, the default NVIDIA node declined
VA-API and the explicit Intel node passed H.264 and Main10 HEVC.

The Linux FFmpeg software route also probes DMA-BUF input using a real
offscreen, acquire-fenced lease and independent keyframe decode. If it cannot
produce or process the sample, the route remains untested rather than being
marked available from a CPU-only encode. Actual producer layouts are still
checked on submission. For a frame carrying a CRTC gamma table, software
readback applies that table; Vulkan uses a warned staged fallback because its
direct processor cannot apply it. If the calibrated conversion cannot be
performed, the encoder reports the failure to the host rather than discarding
the table.

On the RTX 4090, Vulkan Video encoded and decoded H.264 and Main10 HEVC.
Canary's pinned FFmpeg and the host's FFmpeg both produced corrupt AV1 tiles
with the requested constant-rate settings in the tested cases. Qualification
rejects those packets and lets the host assess another encoder at the same
settings. Native NVENC independently decoded AV1 on the same GPU.

Local NVIDIA RTX HDR tests processed SDR DMA-BUF input with NVIDIA NvVFX and
decoded the resulting PQ frames through both native NVENC and PyroWave. Tests
with a missing vendor runtime verified neutral PQ conversion and a scoped
SDK warning. Native PQ input also bypassed the optional enhancement.

Synthetic CRTC gamma tables were applied to Linux NVENC output through its
GPU and CPU staging paths. The fixture exercised table replacement and removal,
and its TrueHDR result matched an independently decoded frame whose source was
calibrated in advance. Intel VA-API directly encoded calibrated NV12 H.264
and P010 HEVC. Linux PyroWave tests compared decoded calibrated SDR and PQ
frames with equivalent already-calibrated input, including the NVIDIA effect.
Native and FFmpeg NVENC use the same GPU-only OpenGL renderer for P010.
On the RTX 4090, Canary's reference and the new renderer both produced luma
code 515 for full-range gray 128, center chroma 512, and clear chroma 511.
CUDA transfers the rendered planes with zero P010 padding. Neutral HDR and
active NvVFX also use the renderer when available. If OpenGL is unavailable,
the CUDA fallback uses its own RGB and gamma interpolation.

In a disposable Linux KVM guest, the patched VKMS driver preserved the exact
gamma table associated with a retained scanout lease after a new atomic
commit. The systemd-activated v2 broker delivered a presenting output and all
256 calibration entries to the nonroot SDK capture client. Feeding a live
leased VKMS frame through encoding and independent decode requires a compatible
physical render node. The guest's virtio render node declined the VKMS buffer
at DRM PRIME import.

On the physical Arch test host, the broker delivered 640×480 AR24 SDR
frames from a real KWin output using the installed driver's legacy lease
path. The RTX 4090 could import a native read-only NVIDIA allocation with
the same block-linear layout. NVIDIA EGL and Vulkan declined the managed
VKMS lease, which wraps the compositor's allocation in a different DMA-BUF
exporter. The EGL dispatch now stays loaded across encoder retirement. The
host preserves the capture lease, reports the import failure through the SDK,
and retains failures for that layout while assessing remaining routes.

The trusted capture broker pairs the protected VKMS lease with the original
NVIDIA allocation and copies from that allocation on the GPU. The encoder
receives a read-only descriptor for independent storage after the copy
completes. Offscreen tests preserved exact 8-bit and 10-bit pixels for the
observed NVIDIA modifier and verified that rewriting the source cannot change
a retained copy. On the Arch host, the normal Core capture path selected
native NVENC and independently decoded 295 H.264 frames in five seconds from
the 640×480 KWin output. Core requested frames at 60 Hz and held the first
snapshot throughout the run.

On native FreeBSD amd64 15.1, the locked encoder suite passed and decoded
software H.264 and HEVC in 8-bit 4:2:0 and 10-bit 4:4:4. The native
`encode-check` also produced a 320×180 BT.709 limited-range keyframe for both
codecs, verified with independent FFprobe and FFmpeg decode. The guest used
FFmpeg 9.0.2 and ran in a disposable KVM instance.
FreeBSD direct DMA-BUF intake uses `libdrm` and GBM from
`graphics/mesa-libs`, with `libva` for VA-API or the Vulkan headers and
loader for Vulkan Video. An external SDK caller selects a DRM render node and
supplies an owned single-plane linear packed RGB DMA-BUF with a native acquire
sync file. A supplied gamma table makes the frame incompatible with these
routes. The provider qualifies NV12 SDR or BT.2020 PQ P010 by importing an
offscreen GBM image and independently decoding the encoded output at the
requested depth and color. The FreeBSD 15.1 Vulkan tests verified rejection of
missing or invalid render nodes and a readable descriptor supplied in place
of a native acquire fence. GPU qualification requires a physical FreeBSD
render device.

On Apple Silicon macOS 26.6.2, the native SDK fixture encoded IOSurface-backed
NV12 H.264 SDR and P010 HEVC Main10 PQ through VideoToolbox. Independent
decoding verified source timing, dimensions, color signaling, and pixels.
The locked core build also selected `streaming.encode/videotoolbox` for both
320×180 SDR checks, which decoded independently.

On HostPC, the Radeon 890M at `dxgi:00000000:00011577` reported support for
high-priority D3D12 compute. The SDK PyroWave provider used the pinned Canary
library and passed native encode/decode with CPU input, shared D3D12 BGRA,
and letterboxed D3D11 scRGB-to-SDR conversion. The native AMF SDK provider
encoded H.264 SDR and HEVC Main10 PQ from shared D3D11 textures. Both cases
verified fence backpressure, source timing, and an independent decode.
H.264 PreAnalysis with lookahead 2 also passed at 640×384, preserving timing
through output and drain. At 320×180 the driver refused PreAnalysis and the
SDK logged the downgrade before using ordinary H.264 at the same settings.
Native AV1 Main10 PQ independently decoded at the negotiated 320×192. A
320×180 request produced padded 320×192 on this driver and the encoder
declined that route during qualification. A 1920×1080 request similarly
produced 1920×1082 and failed exact qualification.
The Windows C bridge linked against FFmpeg 9.1 and also passed its software
x264 and x265 round trips, the explicit `amdvce_ffmpeg` H.264 route, and
Media Foundation H.264 through the AMD hardware encoder.
The linked `amdvce_ffmpeg` route also passed the shared-D3D11 fixture for
BGRA H.264 SDR and FP16 scRGB HEVC Main10 PQ, including fence backpressure
and independent decode.
The locked Windows core selected `streaming.encode/amdvce_ffmpeg` for both
synthetic H.264 and HEVC checks and produced independently decoded
320×180 BT.709 limited-range keyframes with the original timestamps.
The same core selected `streaming.pyrowave/pyrowave` for its PyroWave check,
and a separate decoder verified the saved frame's luma gradient.
Windows NVENC and Quick Sync passed MSVC cross-checks. Their hardware runs
remain pending on Windows NVIDIA and Intel adapters, respectively.
Quick Sync uses Canary's low-delay rate control with the negotiated peak,
an average one bit per second below it, and the encoder's own buffer size.
It first opens HEVC in low-power mode and tries normal power only when
`qsv_slow_hevc` allows the retry.

The Windows FFmpeg AMF route retains Canary's Main10 compatibility override
for Radeon `1002:7340` with AMF `1.4.31.x`. It applies only during codec open
on the private AMF device context and restores the reported runtime version.

On a Windows GPU runner with FFmpeg and FFprobe on `PATH`, set
`STREAMING_TEST_WINDOWS_ENCODER_ADAPTER` to the adapter's `dxgi:<high>:<low>`
identity. Run one of the following tests to exercise a real shared D3D11
texture, a producer fence, and an independent decode. Set
`STREAMING_TEST_WINDOWS_ENCODER_CODEC` to `h264`, `hevc`, or `av1`. Input
defaults to `bgra8`. Set `STREAMING_TEST_WINDOWS_ENCODER_INPUT=scrgb` with HEVC
or AV1 to check 10-bit PQ output from FP16 scRGB input. The fixture defaults
to 320×180. Set `STREAMING_TEST_WINDOWS_ENCODER_SIZE=640x384` for an alternate
even frame size. With hardware and
codec support, set `STREAMING_TEST_WINDOWS_ENCODER_CHROMA=444` to exercise
4:4:4, or `STREAMING_TEST_WINDOWS_ENCODER_DEPTH=10` to exercise 10-bit SDR
from BGRA. For the 8-bit AMD AMF test, set
`STREAMING_TEST_WINDOWS_AMF_LOOKAHEAD=2` to verify that PreAnalysis starts
emitting frames after its lookahead queue fills and preserves source timing.

```powershell
cargo test --locked --manifest-path sdk/modules/Cargo.toml -p streaming-host-encode native_nvenc_shared_texture_roundtrip -- --ignored --nocapture
cargo test --locked --manifest-path sdk/modules/Cargo.toml -p streaming-host-encode native_amf_shared_texture_roundtrip -- --ignored --nocapture
cargo test --locked --manifest-path sdk/modules/Cargo.toml -p streaming-host-encode ffmpeg_amf_shared_texture_roundtrip -- --ignored --nocapture
cargo test --locked --manifest-path sdk/modules/Cargo.toml -p streaming-host-encode ffmpeg_quicksync_shared_texture_roundtrip -- --ignored --nocapture
```

The FFmpeg AMF test also requires the linked FFmpeg development libraries.

On macOS, this opt-in check encodes native IOSurface-backed NV12 and P010
frames as H.264 SDR and HEVC PQ through hardware VideoToolbox. It verifies
the coded timing, color signaling, and pixels with independent FFmpeg tools.

```sh
cargo test --locked --manifest-path sdk/modules/Cargo.toml -p streaming-host-encode native_videotoolbox_iosurface_roundtrip -- --ignored --nocapture
```

The Windows PyroWave provider uses a high-priority D3D12 compute queue for
eligible frames and can use a D3D11 conversion route for scRGB and RTX HDR.
The Windows cross-checks compile the Rust sources and the HLSL entry points.
Native GPU runs are needed to verify queue selection, device
recovery, and end-to-end picture output on each vendor. Native NVENC and AMF
also have GPU conversion paths for shared Windows textures. Advanced AMF
controls and its watchdog still need device qualification.
