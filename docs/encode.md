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
| All | FFmpeg x264 and x265. Windows x64 Core enables the SVT-AV1 provider when the linked FFmpeg supplies it. Other builds can opt in with `vibeshine-encode/software-av1`. |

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
device and library grants through the existing sandbox. [Signed worker configuration](plugin-interfaces.md#run-a-signed-linux-encoder)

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

The Linux Moonlight adapter probes 8-bit and 10-bit 4:2:0 and 4:4:4
independently. A 10-bit capability is offered only if its SDR and PQ probes
both pass. It then qualifies the actual captured DMA-BUF before PLAY. A 10-bit
format does not by itself mean HDR: the captured output determines whether the
encoder and client use SDR or PQ, and native PQ metadata is forwarded over the
encrypted control channel. When requested HDR cannot be prepared and the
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
