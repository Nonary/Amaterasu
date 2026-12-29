# Capture plugins

An existing host can keep its capture function, codec and network loop. Use
the [SDK operation builder](../sdk/host-plugins/README.md#wrap-or-replace-a-call)
for application-specific frames. The [standalone host](../sdk/examples/host-plugins)
shows this with one SDK dependency.

## Use Amaterasu’s capture worker

Register linked providers once at startup. A host using pairing calls
`Pairing::with_capture_plugins` before sharing the service. Windows and
macOS apps with their own identity can call `DesktopCapture::register` on an
existing `PluginManager` instead. Register once per manager.

| Platform | Factory receives | Where the selection runs |
| --- | --- | --- |
| Linux | Pinned `VirtualScreenSource` | Virtual Screen worker with its existing DMA-BUF handoff and observers |
| Windows x64 | Pinned `CaptureRequest` with monitor, route, size, frame rate and `input()` | Moonlight startup, fallback and reopen, or `DesktopCapture` |
| macOS | Pinned `CaptureRequest` with display, size, frame rate and `input()` | Moonlight startup and reopen, or `DesktopCapture` with an app provider or ScreenCaptureKit |

For Windows and macOS, start with the existing manager and video layer.
The example uses the SDK’s `streaming-host-core` and `streaming-host-module-state`
crates. The latter re-exports the SDK operation types.

```rust,ignore
use streaming_host_core::capture::DesktopCapture;
use streaming_host_module_state::operation::{self, Next};
use streaming_host_sdk::{encoder::EncoderFrame, outcome::Decision};

let capture = DesktopCapture::register(&manager, |plugins| {
    plugins.decorate_for("app.count", "Count frames", [], |_, _, _| {
        Ok(|input: &mut (), next: Next<'_, (), Option<EncoderFrame>>, _: &mut Decision| {
            let frame = next.call(input)?;
            if frame.is_some() {
                count_frame();
            }
            Ok(frame)
        })
    })?;
    plugins.replace_for("app.alternate", "Other source", [], |_, ctx, pinned| {
        Ok(operation::capture(ctx, open_alternate(pinned, ctx)?))
    })
})?;
let worker = capture.start_with_provider(request, &video, configure_hooks, open_original)?;
```

`open_original` and `open_alternate` are the host’s existing factories for
`CaptureProvider<Frame = EncoderFrame>`. Each takes the pinned request and
the worker’s provider context. `configure_hooks` receives the context, request
and capture hooks. Pass `|_, _, _| {}` to leave the outer hooks empty. See the
[working test](../sdk/host-runtime/crates/core/src/capture/desktop/tests.rs) for
complete code including the video layer and selection. With pairing, use
`pairing.desktop_capture()` for the same handle. Use `start` for the platform
provider with your video layer, or `start_encoder` with Amaterasu’s encoder.

Choose the provider under `capture.acquire` in the console or save its
`provider` field through the manager. Enable each decorator separately.
Selecting `capture.acquire` restores the original source. Changes apply on
the next open, including a recovery reopen. Existing workers keep their
settings. Only the selected factory opens. A failed replacement never grants
permission to open the original. The host may try the same selection with
another compatible route on the pinned output.

- **Windows** CPU frames must match the negotiated size. D3D11 textures
  can be scaled by the encoder and must belong to the selected adapter.
  Use `check_windows_desktop_with_capture` to check a registered selection.
- **macOS** Use `CaptureOutput::select(Some(id))` or `select(None)` for the
  main display, then `CaptureRequest::new(output, width, height, fps)`.
  [ScreenCaptureKit](../sdk/modules/host/README.md#macos-desktop-capture)
  supplies native NV12. Use `with_input` for a different owner contract.
  `check_macos_desktop` tests the supplied handle through the encoder.
  The [Mac host](macos.md) runs the same selector for `serve` and embedded
  sessions. The SDK repeats a retained idle image inside the built-in source
  while VideoToolbox warms up. A replacement controls its own cadence.
  A blank, suspended or failed source invalidates the retained image.

The command-line encoder check uses the built-in sources when no plugins
are registered. The legacy `VIBESHINE_CAPTURE_HOOKS` route is Linux-only and queues completed
capture metadata outside the capture loop during playback. On Linux and
Windows x64 use [session capture reports](session-hooks.md#offer-encoder-hints-and-observe-capture)
for a signed worker tied to the reviewed PLAY. It receives frame, idle and
error metadata. [Approved portable media copies](../sdk/host/portable/session/isolated-media.md)
require a separate grant for each source.
For linked plugins, grant only trusted code access to the captured frames.

## Verify

Run from the Amaterasu root. The default tests require no desktop access.

```sh
cargo test --locked --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-core --lib capture_plugins
```

On an unlocked Windows workstation with H.264 encoding, run the interactive
checks in the desktop session. The two offscreen Mac checks use generated
frames and require an H.264 encoder, native VideoToolbox and the FFmpeg CLI.
Only the last Mac check needs Screen Recording permission. On a Mac, grant
access to the app running the test, then relaunch it. The shipping SDK never
asks the user for access. The live tests keep frames in memory. The Windows checks include two encrypted PLAY requests on
loopback, with the replacement selected first and the original restored on relaunch.

```sh
# Windows x64
cargo test --locked --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-core --lib windows_capture_plugins_ -- --ignored --test-threads=1
# macOS
cargo test --locked --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-core --lib macos_streaming:: -- --ignored --test-threads=1
cargo test --locked --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-core --lib macos_capture_plugins_encode_ -- --ignored --test-threads=1
cargo test --locked --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-core --lib macos_capture_plugins_live_desktop -- --ignored --test-threads=1
```
