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

See [`examples/console_exclusive_display.cs`](../examples/console_exclusive_display.cs) for a standalone zero-dependency C# reference implementation (`--probe` validates all 5 CCD struct sizes: `PATH=72`, `MODE=64`, `TARGET_NAME=420`, `SOURCE_NAME=84`, `ADAPTER_NAME=276`). Verified live on Windows 11 build 26300: the Sunshine Virtual Display appeared with `TECH=10` (`DISPLAYPORT_EXTERNAL`), `ADAPTER=\\?\ROOT#DISPLAY#0000#...`, and `PATH=\\?\DISPLAY#SDD...`; `--watch` applied exclusive topology (`SetDisplayConfig rc=0`) and `--restore` restored both displays cleanly (`rc=0`). The reference helper waits up to 2 s for the watcher mutex during `--restore` and skips fallback topology changes when the physical display is already active to avoid a double-restore race.

---

## 3. Additional Windows Issues Observed in Live Logs

### 3.1 Dual-GPU `adapter_name` collision on startup

On a host with both a discrete GPU and an integrated GPU, explicitly saving `"adapter_name"` (e.g., the dGPU's marketing name) in `core.sqlite` causes startup warnings:

> `Could not select the saved Windows encoder adapter: More than one Windows adapter matches the saved identity`

along with AV1 profile probe failures. Removing `adapter_name` lets Amaterasu auto-select the encoder adapter cleanly without errors.

### 3.2 `gamepad: "x360"` VHF fallback warning

Setting `"gamepad": "x360"` emits a fallback warning on Windows because the Vibeshine VHF driver does not create an XUSB device and maps Xbox 360 requests to another Xbox profile (see [Apollo Backwards Compatibility](apollo-compatibility.md#controllers)). Switching `"gamepad"` to `"auto"` eliminates the warning and allows native profile selection (Xbox One / Xbox Series / DualShock 4 / DualSense / Switch Pro).

### 3.3 `virtual_display_mode` unset on RDP seats

In a standard Microsoft RDP seat where `virtual_display_mode` is unset (defaulting to `"per_client"`), every stream launch attempts Sunshine Virtual Display preparation and logs two avoidable warnings (`Windows virtual display preparation did not complete` and `The automatic virtual display could not be prepared`). Setting `"virtual_display_mode": "disabled"` on RDP seats removes both warnings.

### 3.4 Updated WGC desktop capture provider `0x80070057` fallback

On Windows 11 builds running the updated WGC capture provider alongside virtual display creation, logs can show:

> `The updated desktop capture provider could not start: Windows could not create a Graphics Capture item for the selected monitor (0x80070057)`

The host recovers by falling back to the bundled WGC FP16 path.

### 3.5 Extra RTSP `SETUP` frame from iOS/iPadOS clients

During stream negotiation from iOS/iPadOS Moonlight/VoidLink clients, both console and RDP hosts log:

> `RTSP request not accepted (last accepted=SETUP video; waiting for SETUP control): Unexpected Moonlight RTSP method or target`

The stream continues after fallback, suggesting an extra/unexpected `SETUP` probe between `SETUP video` and `SETUP control`.

### 3.6 UAC input-desktop denial

When a UAC prompt appears during a console stream, desktop capture logs:

> `Windows did not grant the duplication worker access to the input desktop`

This matches the behavior tracked in upstream input-desktop/elevation reports.
