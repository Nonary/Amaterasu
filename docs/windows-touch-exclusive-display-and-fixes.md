# Windows Touch Input, Console Exclusive Virtual Display, and Runtime Findings

This document records empirical findings from running Amaterasu v1.0.8 on Windows 11 (build 26100/26300) across both an interactive console session and a concurrent persistent RDP session, using iOS/iPadOS Moonlight/VoidLink clients.

## 1. Native Touch Input (`LI_FF_PEN_TOUCH_EVENTS`) and `client/pointer.rs` Decode Bug

### Required host configuration

For non-Apollo Moonlight/VoidLink clients to receive `LI_FF_PEN_TOUCH_EVENTS` and transmit native touch/pen packets:

- Set `settings:builtin:streaming.apollo-compat` `values.mode = "enabled"`.
- Set `native_pen_touch = true` under `builtin:vibeshine-core`.
- Ensure the paired client record includes both `TOUCH` (`1 << 9`) and `PEN` (`1 << 10`) bits in `perm`.

On Windows 11, `CreateSyntheticPointerDevice(PT_TOUCH)` and `PT_PEN` succeed in **both** the physical console session (Session 1) and a persistent loopback RDP session (Session 2).

Before enabling `streaming.apollo-compat`, clients did not receive `LI_FF_PEN_TOUCH_EVENTS` and zero `client.pointer` events reached the host.

### Observed failure pattern in `host-runtime/crates/core/src/client/pointer.rs`

Once `streaming.apollo-compat` was enabled, a 120 Hz iPadOS touch gesture produced the following exact log sequence on the host:

1. `t = 0 ms`: `Malformed Moonlight input skipped` (initial packet rejected during decode).
2. `t = +52 ms` through `t = +441 ms` (every ~8.3 ms = 120 Hz): **52 consecutive** `Screen pointer input skipped: No matching pointer contact is active` (`client.pointer` warning).

### Root cause in `Streaming-SDK`

In `host-runtime/crates/core/src/client/pointer.rs`:

1. `axis(bytes)` returns `None` if **any** float field is non-finite (`!value.is_finite()`):

   ```rust
   fn axis(bytes: &[u8]) -> Option<u16> {
       let value = f32::from_le_bytes(bytes.try_into().ok()?);
       value
           .is_finite()
           .then(|| (value.clamp(0., 1.) * 65535.).round() as u16)
   }
   ```

   `decode(TOUCH_PACKET, data)` applies `axis()` strictly to **all five** float fields (`x`, `y`, `pressure`, `major`, `minor`). For comparison, `LizardByte/Sunshine`'s `from_clamped_netfloat` clamps without rejecting the entire packet. Clients on non-3D-Touch hardware (such as iPadOS `UITouch`) can emit `NaN` or non-finite values in optional telemetry (`pressureOrDistance`, `contactAreaMajor`, or `contactAreaMinor`), causing `Phase::Down` to be discarded completely.

2. Once `Phase::Down` is dropped, `Contacts::apply` rejects every subsequent `Phase::Move` for that `pointerId` with `ErrorKind::InvalidData` (`"No matching pointer contact is active"`):

   ```rust
   None if matches!(phase, Phase::Down | Phase::Hover) => ...,
   _ => return Err(ErrorKind::InvalidData.into()),
   ```

   Even a single lost/dropped `Phase::Down` (or an iOS client sending `Move` without a prior decoded `Down`) kills the entire touch gesture at 120 Hz.

### Suggested upstream fix

- Keep `x` and `y` strictly finite (reject invalid screen coordinates).
- Add a helper for optional telemetry (`pressure`, `major`, `minor`) that maps non-finite floats (`NaN`/`Inf`) to `0` instead of returning `None` and dropping the whole `SS_TOUCH_PACKET` / `SS_PEN_PACKET`.
- Optionally, in `Contacts::apply`, promote an orphaned `Phase::Move` for an unknown `pointerId` (or log it at debug level with rate limiting) when no slot is active, rather than spamming 120 Hz warnings for the entire drag gesture.

### RDP mouse cursor visibility bug (`POINTER_FEEDBACK_NONE` vs `POINTER_FEEDBACK_DEFAULT`)

In `host-runtime/crates/core/src/moonlight/input/direct/windows.rs`, `Device::open` calls `CreateSyntheticPointerDevice(kind, count, POINTER_FEEDBACK_NONE)` (`3`). Empirical `GetCursorInfo()` measurements on Windows 11 build 26300 (`EnableCursorSuppression = 1` on both sessions) prove that `POINTER_FEEDBACK_NONE` behaves oppositely on a standard Microsoft RDP (`RdpIdd`) session versus the physical console session:

| Session | Feedback mode | Before `DOWN` | During `DOWN` | After `UP` |
| --- | --- | --- | --- | --- |
| Console (Session 1, `hid=18`) | `POINTER_FEEDBACK_NONE` (`3`) | `0x1` (`SHOWING`) | `0x2` (`SUPPRESSED`) | `0x2` (`SUPPRESSED`) |
| RDP (Session 2, `hid=0`, `SM_DIGITIZER=0`) | `POINTER_FEEDBACK_NONE` (`3`) | `0x2` (`SUPPRESSED`) | **`0x1` (`SHOWING`)** | `0x2` (`SUPPRESSED`) |
| RDP (Session 2, `hid=0`, `SM_DIGITIZER=0`) | `POINTER_FEEDBACK_DEFAULT` (`1`) | `0x2` (`SUPPRESSED`) | **`0x0` (`HIDDEN`)** | `0x2` (`SUPPRESSED`) |

Passing `POINTER_FEEDBACK_DEFAULT` (or selecting it when running inside a remote session via `GetSystemMetrics(SM_REMOTESESSION)`) keeps the cursor hidden during native touch contact in RDP instead of flashing `CURSOR_SHOWING`.

---

## 2. Console Exclusive Virtual Display on v1.0.8 & Exact Sunshine CCD Detection

### Behavior observed on v1.0.8

Amaterasu v1.0.8 predates `Streaming-SDK` commit `9c9dd251`. When configured for `virtual_display_mode = "per_client"`, `virtual_display_layout = "exclusive"`, and `dd_configuration_option = "ensure_only_display"`, launching a stream on the console host can fall back to an extended desktop layout after reporting:

> `The requested virtual display layout would change other monitors`

### Pitfall when detecting Sunshine Virtual Display via Windows CCD

A naïve helper checking `monitorFriendlyDeviceName` for `"Sunshine"` or rejecting indirect output technologies will miss the virtual display in practice:

- The Sunshine Virtual Display Driver (`ROOT\DISPLAY\0000`) reports `DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_WIRED` (`16`), `INDIRECT_VIRTUAL` (`17`), or `DISPLAYPORT_EXTERNAL` (`10`, for high-refresh HDR sinks) — matching `sunshine_output()` in `modules/host/display-engine/src/windows/virtual_display/native/topology.rs`.
- Its `monitorFriendlyDeviceName` is typically the client's device name rather than `"Sunshine"`, and its monitor interface path uses the `DISPLAY#SDD` EDID prefix (e.g., `\\?\DISPLAY#SDD...`), not `DISPLAY#SUN`.
- Matching the **adapter PnP path** via `DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME` (`type = 4`, struct size `276` bytes) for `ROOT#DISPLAY#0000` matches the exact same adapter identity check used by Amaterasu itself, while excluding RDP/Remote displays.

### Safe CCD exclusive topology pattern

Mirroring `topology.rs::exclusive`:

1. Call `GetDisplayConfigBufferSizes` / `QueryDisplayConfig` with `QDC_ONLY_ACTIVE_PATHS | QDC_VIRTUAL_MODE_AWARE`.
2. Save the full pre-exclusive `paths[]` and `modes[]` baseline atomically before changing display layout.
3. Clone `modes[]` intact (preserving all original source/target/desktopImage mode indices, including packed virtual-mode high/low 16-bit indices — CCD ignores unreferenced mode slots).
4. Extract the virtual display's source mode index (`(modeInfoIdx >> 16) & 0xFFFF` when `DISPLAYCONFIG_PATH_SUPPORT_VIRTUAL_MODE` is set), set `srcPosX = 0` and `srcPosY = 0`, and apply the single path with:
   `SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_VIRTUAL_MODE_AWARE | SDC_ALLOW_CHANGES`.
5. Restore the saved baseline on stream end/pause (`--restore`), if the virtual display disappears, or on emergency hotkey (`Ctrl+Alt+Shift+R`), with `SDC_TOPOLOGY_EXTEND` / `SDC_TOPOLOGY_INTERNAL` fallbacks if the saved config fails to bring back a physical display.

See [`examples/console_exclusive_display.cs`](../examples/console_exclusive_display.cs) for a standalone zero-dependency C# reference implementation (`--probe` validates all 7 CCD struct sizes: `PATH=72`, `MODE=64`, `TARGET_NAME=420`, `SOURCE_NAME=84`, `ADAPTER_NAME=276`, `DPI_GET=32`, `DPI_SET=24`). Verified live on Windows 11 build 26300: the Sunshine Virtual Display appeared with `TECH=10` (`DISPLAYPORT_EXTERNAL`), `ADAPTER=\\?\ROOT#DISPLAY#0000#...`, and `PATH=\\?\DISPLAY#SDD...`; `--watch` applied exclusive topology (`SetDisplayConfig rc=0`) and `--restore` restored both displays cleanly (`rc=0`). The reference helper waits up to 2 s for the watcher mutex during `--restore` and skips fallback topology changes when the physical display is already active to avoid a double-restore race.

### Per-monitor DPI scaling (`dd_virtual_display_scale` scope & Windows CCD cap)

In `Streaming-SDK` `host-runtime/crates/core/src/moonlight/windows_display.rs:155`, `dd_virtual_display_scale` only feeds `RemoteLayout` (`SUNSHINE_REMOTE_IDDCX`), **not** the local console `SunshineVirtualDisplayDriver`. The reference helper therefore applies Windows per-monitor CCD DPI scaling directly after isolating the virtual display (and provides `--scale-now [percent]` for an already-active display) using:

- `DISPLAYCONFIG_DEVICE_INFO_GET_DPI_SCALE` (`-3`, `32` bytes) and `DISPLAYCONFIG_DEVICE_INFO_SET_DPI_SCALE` (`-4`, `24` bytes) targeting `path.sourceInfo.adapterId` / `path.sourceInfo.id`.
- Windows' scale ladder `{100, 125, 150, 175, 200, 225, 250, 300, 350, 400, 450, 500}`, with `recommendedIdx = -minScaleRel` and `desiredRel = clamp(targetIdx - recommendedIdx, minScaleRel, maxScaleRel)`.
- **Resolution cap observed live:** On a `2532x1170` virtual display, Windows CCD returns `minScaleRel=0, curScaleRel=3, maxScaleRel=3` (capping effective scaling at **`175%` / `168x168` DPI**, because `1170 / 2.0 = 585 < 600` logical px). On taller resolutions (e.g., `2752x2064`), `200%` is within `[minScaleRel..maxScaleRel]` and is applied automatically.

---

## 3. Additional Windows Issues Observed in Live Logs

### 3.1 Dual-GPU `adapter_name` collision on startup

On a host with both a discrete GPU and an integrated GPU, explicitly saving `"adapter_name"` (e.g., the dGPU's marketing name) in `core.sqlite` causes startup warnings:

> `Could not select the saved Windows encoder adapter: More than one Windows adapter matches the saved identity`

along with AV1 profile probe failures. Removing `adapter_name` lets Amaterasu auto-select the encoder adapter cleanly without errors.

### 3.2 `gamepad: "x360"` VHF fallback warning & Console VHF availability

Setting `"gamepad": "x360"` emits a fallback warning on Windows because the Vibeshine VHF driver does not create an XUSB device and maps Xbox 360 requests to another Xbox profile (see [Apollo Backwards Compatibility](apollo-compatibility.md#controllers)). Switching `"gamepad"` to `"auto"` eliminates the warning and allows native profile selection (Xbox One / Xbox Series / DualShock 4 / DualSense / Switch Pro).

Separately, even with `"gamepad": "auto"` and `ROOT\VIBESHINEVIRTUALGAMEPAD\0000` healthy (`DEVPKEY_Device_ProblemCode = 0`), a console session linked to the `multiuser` gamepad provider logged:

> `Controller unavailable: Controller initialization failed`
> `Multiuser controller restricted: The session's native VHF controller is unavailable`

On that same host, `SWD\SYNTHETICGAMEPADENUM\SYNTHETICGAMEPAD0` (`oem187.inf`, provider `XBOX`) was in error state `ProblemCode = 10` (`CM_PROB_FAILED_START`, status `0xC0000182`).

### 3.3 `virtual_display_mode` unset on RDP seats

In a standard Microsoft RDP seat where `virtual_display_mode` is unset (defaulting to `"per_client"`), every stream launch attempts Sunshine Virtual Display preparation and logs two avoidable warnings (`Windows virtual display preparation did not complete` and `The automatic virtual display could not be prepared`). Setting `"virtual_display_mode": "disabled"` on RDP seats removes both warnings.

### 3.4 Updated WGC/DXGI desktop capture fallbacks

On Windows 11 builds running the updated capture provider alongside virtual display creation or RDP seats, logs show:

- Console: `The updated desktop capture provider could not start: Windows could not create a Graphics Capture item for the selected monitor (0x80070057)`, followed by `DXGI could not acquire a desktop presentation (0x887A0026)` and `Windows capture selected a temporary provider`.
- RDP: `Could not open Windows desktop capture: The DXGI and GDI monitor coordinates disagree before Windows Graphics Capture` and `The selected Windows route changed its frame format`, falling back to DXGI Desktop Duplication, which then logs `DXGI supplied the hardware pointer separately from the desktop image`.
- Both hosts: repeated `Windows Graphics Capture supplied no valid compositor QPC timestamp` warnings during active capture (falls back to host monotonic timestamp).

### 3.5 On-device soft keyboard input dropped (`InputEvent::Text`)

In `Streaming-SDK` `modules/host/input-devices/src/windows.rs:153`, `WindowsInput::inject` handles `InputEvent::Key`, `PointerButton`, `PointerMove`, and `Scroll`, and falls through on `InputEvent::Text`:

```rust
_ => Ok(Some("The input event has no Windows desktop mapping"))
```

Client soft-keyboard text events therefore produce no input on Windows (both console and RDP hosts). Upstream should translate `InputEvent::Text` to Unicode `SendInput` events using `KEYEVENTF_UNICODE`. As an immediate local workaround, enable Windows' Touch Keyboard auto-invoke per user under `HKCU\Software\Microsoft\TabletTip\1.7` (`EnableDesktopModeAutoInvoke = 1`, `TouchKeyboardTapInvoke = 2`, both `REG_DWORD`).

### 3.6 Extra RTSP `SETUP` frame from iOS/iPadOS clients

During stream negotiation from iOS/iPadOS Moonlight/VoidLink clients, both console and RDP hosts log:

> `RTSP request not accepted (last accepted=SETUP video; waiting for SETUP control): Unexpected Moonlight RTSP method or target`
> `Moonlight RTSP exchange did not complete: The RTSP frame was invalid (RTSP_INVALID_FRAME)`

The stream continues after fallback, suggesting an extra/unexpected `SETUP` probe between `SETUP video` and `SETUP control`.

### 3.7 Audio routing, discontinuities, and shutdown cleanup deadlines

- **Local audio routing (both hosts):** `Local audio routing unavailable: The desktop audio provider captures an output but does not change playback routing` (route apps to a non-playing sink to silence local speakers).
- **Audio discontinuity (console):** `Desktop audio capture discontinuity: The render endpoint reported missing PCM samples`.
- **Encoder shutdown cleanup deadline (console):** On stream end, both `streaming.nvenc` and `host.video.encoder` logged `Provider cleanup exceeded its deadline: The layer did not finish work and release resources within its shutdown deadline`.

### 3.8 Benign WARN noise on Windows hosts

- **Lutris autosync on Windows (both hosts):** `Could not sync the lutris game library: The local game library was not found` logs every ~60 s.
- **Startup encoder probe warnings (dual-GPU NVIDIA + AMD iGPU):** Probing unavailable backends (`AMD AMF`, `DXGI found no matching AMD hardware adapter`, `D3D11 0x887a0002`, `FFmpeg code -22`, `NVENC cannot encode YUV 4:4:4`, `PyroWave` not installed, `Av1` profile unavailable) emits ~50+ WARN entries at every host startup before falling back cleanly to supported NVENC routes.

### 3.9 UAC input-desktop denial (and `PromptOnSecureDesktop = 0` verification)

When a UAC prompt appears during a console stream with the default secure desktop enabled, desktop capture logs:

> `Windows did not grant the duplication worker access to the input desktop`

and unprivileged restore calls fail with `SetDisplayConfig rc=5` (Access denied), which can leave a stale backup baseline and block the next launch with `Virtual display preparation conflicts with an active or unconfirmed display operation` / `STREAM_PREPARATION_DEADLINE_EXCEEDED`. With `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System\PromptOnSecureDesktop = 0` (keeping `EnableLUA = 1`, `ConsentPromptBehaviorAdmin = 5`, `ConsentPromptBehaviorUser = 3`), an elevated PowerShell UAC prompt completed live over the active console stream (`ELEVATED=True`, exit `0`).
## Feature Parity Additions (Vibepollo / Vibeshine / Sunshine)

In addition to the touch, soft-keyboard, WGC border, and exclusive-display fixes above, the accompanying SDK PR (`Nonary/Streaming-SDK#7`) adds six Windows features matching Vibepollo / Vibeshine / Foundation Sunshine:

1. **Native Windows Real-Time Hardware Metrics (`admin/telemetry_windows.rs`)**: Populates `/api/host/info` and `/api/host/stats` on Windows with CPU model/%, RAM, DXGI GPU info, network interface/link speed/RX/TX bps (`GetIfTable2`), and optional dynamic `nvml.dll` GPU temp, utilization, encoder utilization, and VRAM.
2. **Automatic Virtual Audio Sink Switching (`modules/host/audio/src/wasapi/routing.rs`)**: Switches Windows' default playback endpoint (`eConsole`, `eMultimedia`, `eCommunications`) via `IPolicyConfig::SetDefaultEndpoint` (friendly name or WASAPI ID) when `localAudioPlayMode == 0` and `virtual_sink` is set, restoring the previous speaker endpoint on stream exit (skipped automatically inside isolated RDP seats).
3. **Keep-Awake During Streams (`moonlight/media/keep_awake.rs`)**: Acquires `SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED)` on the media worker thread and restores `ES_CONTINUOUS` on drop.
4. **Host End-Stream Hotkey (`moonlight/windows_recovery.rs`)**: Registers `end_stream_hotkey` + `end_stream_hotkey_modifiers` (e.g., `Ctrl+Alt+Shift+Q`) whenever a stream is active or paused on both console and multi-seat hosts.
5. **Gamepad-to-Mouse Emulation & Keyboard Remapping (`moonlight/input_features.rs`)**: Supports `back_button_timeout` (hold Back/Select to toggle Mouse Mode with stick acceleration, scrolling, clicks, and clean button release on exit), `key_rightalt_to_key_win`, and custom VK `keybindings`.
6. **Flexible RTSP `SETUP` (`moonlight/negotiation.rs`, `host/src/rtsp.rs`, `rtsp_framing.rs`)**: Accepts `audio`, `video`, and `control` `SETUP` in any order and answers unknown optional targets (e.g. `streamid=mic/0/0`) with `404 Not Found` without failing the handshake.
## AlkaidLab/foundation-sunshine Feature Parity (v15 / Dashboard v9)

In addition to the Vibepollo/Vibeshine features above, the following features ported from [`AlkaidLab/foundation-sunshine`](https://github.com/AlkaidLab/foundation-sunshine) are implemented in `Nonary/Streaming-SDK#7` and the Windows MultiSeat host dashboard (`v9`):

1. **Dynamic Live Bitrate Control (`0x5506`)**: Adjusts encoder bitrate mid-stream without disconnecting (`moonlight/dynamic_params.rs`), obeying `max_bitrate` and echoing a reliable `0x5506` acknowledgement.
2. **Cemuhook DSU Motion Server (`UDP :26760`)**: Pure-Rust Cemuhook v1001 server (`moonlight/dsu_server.rs`) forwarding live controller gyro and accelerometer data to emulators (configurable via `dsu_server_enable` and `dsu_server_port`).
3. **Stream Event Webhooks (`webhook.rs`)**: Non-blocking HTTP/HTTPS JSON POST notifications for stream start/end events (`webhook_enabled`, `webhook_url`, `webhook_timeout_ms`).
4. **ENet `ping_timeout` Control Timeout Parity**: Wires the existing `ping_timeout` setting onto the ENet control peer (`idle_timeout_ms`), matching Foundation Sunshine `#1837`.
5. **Multi-Store Windows Game Scanner (`GET /api/apps/scan`)**: Auto-discovers Xbox/GamePass (`MicrosoftGame.config`), Epic Games (`.item`), and GOG Galaxy (registry) titles alongside Steam.
6. **MultiSeat Dashboard v9 (Health Doctor + Away Mode + Game Scanner)**: Adds `GET /api/doctor` (7 host health checks covering dual-host listeners, clickable UAC policy, VHF gamepad, RDP hook/DWM Hz, audio isolation, NVML GPU, and DSU port), `POST /api/away-mode` (screen-off streaming via `SC_MONITORPOWER` without sleeping + instant wake), and `GET /api/scan-games`.
