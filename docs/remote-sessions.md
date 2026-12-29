# Vibeshine remote sessions

The default distribution installs the [remote sessions plugin](../sdk/modules/host/remote-sessions/src/lib.rs) on Linux and x86-64 Windows. The `session-menu` feature selects this native provider. Set `STREAMING_SESSION_MENU=none` to omit it, or supply a Linux operator file for a signed replacement. See [session controls](client-extensions.md#add-session-controls) before changing providers. Pair a Moonlight client and refresh its app list. The host works with or without a primary client protocol.

| Moonlight tile | What happens |
| --- | --- |
| Remote Input | The client receives a paced black video stream and can use its permitted input devices. The host opens no desktop capture, display or audio source for this connection. |
| Remote Monitor | Open a private virtual display. Selecting the built-in tile again resumes a retained display first. If all this device's screens are streaming, it can add another within the host limit. |
| Resume | Return to a retained monitor, or resume or join the game when there is no monitor to resume. |
| Disconnect Monitor | Release this device's Remote Monitor screens. A game sharing the first screen keeps its own reference to that display. |
| Disconnect Input | End only this device's Remote Input connection. |
| Terminate | Close the running game and its viewers. Independent remote sessions stay connected. |

Use **Disconnect Input** before starting a monitor, and **Disconnect Monitor** before switching profiles or starting Remote Input. These controls finish with a Moonlight status message (410). They do not start another stream.

## Configure the host

Use **Library → Moonlight remote sessions** to hide or restore a built-in tile. Hiding also prevents new launches from clients with cached IDs. Existing owners keep their reconnect and disconnect controls. Independent monitor profiles stay available.

Choose **Library → Add application → Remote Monitor profile** to create a named screen. A profile supports one screen per paired device. You can choose a cover and override three settings independently. **Use host setting** removes the override. A profile never runs application or preparation commands, including commands left in an imported record.

In **Settings → Display** the following host settings apply.

| Setting | Default | Effect |
| --- | --- | --- |
| Virtual screen limit | 4 | Allow 1–8 managed screens, subject to available outputs. A shared display counts once. Lowering the limit preserves existing screens and their resumes. |
| Mute audio on Remote Monitor | Off | Omit desktop audio on this monitor's stream. The monitor keeps local playback enabled. |
| Remove it when the Remote Monitor stream ends | Off | Release the monitor after its stream ends. Otherwise retain the display for Resume. |
| Remove it when the client disconnects | Off | Release on a control disconnect, timeout or operator disconnect. |
| Terminate on the first request | Off | By default, another device must select Terminate twice within 60 seconds. The game owner can quit directly. |
| Confirm before replacing a running app | On | Repeat the same app selection within 60 seconds to confirm replacement. The confirmation belongs to that device and running game. |

Open **Devices → Arrange client displays** to check the host limit and each device’s starting, streaming, retained and stopping screens. The counts refresh while the section is open. The arrangement preview saves preferences separately. Core currently places new displays automatically. Move active displays in the operating system’s display settings.

When a remote role is active, use **Terminate** to end the game before launching a different one. A second paired Moonlight client with viewing permission can choose **Resume** or select the running game to join it. Up to three additional channels are available for viewers and input connections. Each device can have one ordinary stream. Viewers borrow the original display and capture settings. Start connections from a single IP one at a time so each encrypted RTSP negotiation has an unambiguous channel. Each additional connection uses its own three UDP ports returned by RTSP SETUP.

With a fixed HTTP port, the primary stream uses UDP offsets +9 through +11. Additional viewers and input connections try +12 through +20 in groups of three. For example, HTTP 48989 uses UDP 48998–49000 for the primary and 49001–49009 for additional clients. Restrict access to trusted clients. If all groups are busy, the host tries dynamic ports, which a firewall may block. Remote Monitor uses dynamic ports.

## Display requirements

On Linux, enable display management and provision private [Virtual Screen outputs](web-console.md). The broker must confirm ownership of a vacant connector. On KDE, a new screen that needs placement goes to the right of the desktop with the last priority. Core checks for overlapping or mirrored outputs before capture, including on resume. On Windows, install the Sunshine virtual display driver. Core requests an owned extended monitor and verifies the capture interface against the driver lease. If the host cannot verify a private display, it cannot substitute a physical screen or a borrowed output. The first monitor can share the same paired device's compatible owned game display in either launch order. Additional monitors use independent leases.

On Linux, update the [capture broker](linux-vkms.md) along with Core. A connection on the older broker reserves the NVIDIA snapshot lock for its whole lifetime and can prevent a second screen from streaming. Let those connections finish before testing simultaneous screens.

## Implementation and checks

The reference is Vibeshine v2 at `e8afe942c046e667dfed74efe122171ff558db33`, specifically `src/remote_session.cpp`, the Moonlight paths in `src/nvhttp.cpp`, the synthetic black source and the six PNGs from `src_assets/common/assets/remote-session/`. The plugin supplies SDK session buttons, aliases, ordering, client rows, artwork and monitor plans. The [SDK](https://github.com/Nonary/Streaming-SDK/blob/main/host/src/session/screens.rs) supplies reusable slot selection and a [blank frame source](https://github.com/Nonary/Streaming-SDK/blob/main/host/src/stream/blank.rs). The [Core adapter](../sdk/host-runtime/crates/core/src/moonlight/remote.rs) owns certificate-bound state, permissions, launch reservations, media and cleanup. The [optional Apollo dialect](apollo-compatibility.md) has separate wire identities.

The v2 controls use IDs 2147483501–2147483507 and UUIDs ending in 0001–0007. The plugin recognizes ranked and legacy IDs. The secondary game tile uses a collision-checked ID derived from the actual game. It is bound to the pairing and the lifetime of that game. Saved monitor profiles use their own unique UUIDs, `remote-monitor-profile: true` and optional boolean values under `config-overrides` for `remote_monitor_mute_audio`, `remote_monitor_disconnect_on_stream_end` and `remote_monitor_disconnect_on_client_disconnect`.

Run the workspace tests and [lifecycle checks](network-lifecycle.md#maintained-layer-coverage). For the optional end-to-end checks, build the [Moonlight Common C receiver](apollo-compatibility.md#reproduce-the-two-client-checks) and export its path as `VIBESHINE_TEST_MOONLIGHT_CODEC_ORACLE`. Set `STREAMING_TEST_FFMPEG` to FFmpeg. On Linux, run `export STREAMING_TEST_APP_ROOT="$PWD"` from the Amaterasu checkout so the runtime tests can find the browser fixtures in `web`. Install Playwright there, point `STREAMING_WEB_DIR` at the built console and set `CHROMIUM_PATH` to Chromium.

```sh
codex-project-build cargo test --offline --locked --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-core --lib \
  tests::remote_sessions -- --include-ignored --skip live_private_connector --test-threads=1
```

The receiver test decodes the delivered pictures and checks all RGB channels. The two-client check disconnects one encrypted Remote Input receiver, verifies continued delivery to its peer and checks independent graceful termination. On Windows, only set `VIBESHINE_TEST_PRIVATE_DESKTOP=1` on a disposable desktop with visible nonblack content. The opt-in checks exercise F13 and pointer movement. Another check starts a game and Remote Input together, decodes their separate outputs, ends the game and checks that the input receiver continues to get black frames. Keep `--test-threads=1` so independent test hosts do not contend for that desktop. Each multi-client check still runs simultaneous receivers.

Display-provider fixtures and the encrypted refusal test can run without a live driver. A successful real monitor stream still needs an installed driver, an active graphical session and a verified capture route.

To exercise a real Linux monitor, use a dedicated graphical session with the private display and capture brokers. This check temporarily extends the desktop, denies all device input and disables audio. Set `VIBESHINE_TEST_REMOTE_MONITOR` to the first vacant managed connector that the allocator will choose. It normally starts with Virtual-2, leaving Virtual-1 available for games. For example, on card 2 with Virtual-2 vacant, run the following command with the receiver and decoder from above.

```sh
VIBESHINE_TEST_REMOTE_MONITOR=card2-Virtual-2 codex-project-build cargo test \
  --offline --locked --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-core --lib tests::remote_sessions::live_private_connector \
  -- --ignored --nocapture
```

The test verifies the selected connector before PLAY. It decodes the first picture in memory on launch and resume, verifies that KScreen reports a separate extension, then waits for Disconnect Monitor to release the connector. The [two-worker GPU check](linux-vkms.md#check-concurrent-gpu-snapshot-workers) exercises concurrent broker ownership without changing the desktop. It does not start two live monitor streams.
