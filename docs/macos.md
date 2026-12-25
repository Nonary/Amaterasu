# Stream from macOS

Run Amaterasu in the signed-in desktop session. The host saves its identity
in the user's local Keychain. Keep the same database, macOS account and
signing identity across restarts. Keep the database private. A missing or
inaccessible credential stops startup for an existing identity.

## Start the host

Use macOS 13 or newer for display and system audio, a Rust toolchain, Xcode
command-line tools and Node.js. Install FFmpeg development libraries,
pkg-config and Opus for the target architecture. From the repository root
with the pinned SDK checked out, build the console and host.

```sh
(cd web && npm ci && npm run build)
cargo build --locked -p vibeshine-host --bin vibeshine-core
```

Start the process in the local graphical login. An SSH shell can lack
access to the login Keychain or the desktop. Use a private database directory.
Replace the example address with the permitted viewer's IPv4 address.

```sh
umask 077
state="$HOME/Library/Application Support/Amaterasu"
mkdir -p "$state"
VIBESHINE_WEB_DIR="$PWD/web/dist" target/debug/vibeshine-core serve \
    "$state/host.sqlite" --init-port 47989 192.168.1.42
```

With no peer addresses the service listens on loopback. The console stays
on loopback even with peers configured. Use the actual ports printed by
the host. The HTTP port is the base. HTTPS uses base − 5, RTSP uses
base + 21, and video, control and audio use UDP base + 9 through base + 11.
A client can add the host directly if multicast discovery is unavailable.

1. Grant the trusted host application **Screen & System Audio Recording**
   for live capture. Restart the application if prompted. The SDK checks the
   existing grant without opening a prompt. The host never needs microphone
   access. A packaged application should request consent in its own UI.
2. Open the local console at the printed HTTPS address. Create the
   administrator on first use, then approve the device using the PIN
   displayed by its viewer. For embedded hosts, present the ticket and
   requesting address locally and use `Pairing::submit_pin`.
   `Pairing::host_id` and `Pairing::certificate_sha256` expose the public
   values a viewer can pin through a trusted channel.
3. Start **Desktop** with H.264 SDR and stereo sound. The host selects the
   main display unless an active numeric display ID is set. HEVC 8-bit
   4:2:0 is offered only after qualification. Use **Quit** in the viewer
   to release the session. Disconnecting can leave the session resumable.
4. For keyboard and mouse control, grant the host **Accessibility** as
   well as the applicable device permissions in Amaterasu. A viewer
   without input permission can still watch.

## Scope

ScreenCaptureKit supplies 8-bit NV12 surfaces and stereo system audio.
The host preserves BT.709 limited range and uses VideoToolbox. For audio,
provide `libopus.0.dylib` under the host application's `Contents/Frameworks`
or install Opus with Homebrew. Named audio sinks are unsupported. The Mac
continues using its local playback routing.

A request for a private monitor or required isolation is rejected before
the physical desktop opens. The Mac does not provide a virtual monitor driver,
controller emulation, pen, touch, HDR, PyroWave or an application frame
limiter. [Capture plugins](capture-plugins.md) can wrap the platform
source or supply their own compatible frames.

## Verify without reading the desktop

On a Mac with an active display and VideoToolbox, run the integration test
from the repository root. It opens the real pairing and encrypted RTSP
listeners on loopback. A linked capture replacement supplies generated
Core Video buffers and a decorator observes the selected source. The test
checks PLAY, then cancels the session. Audio is disabled for this check.

```sh
cargo test --locked -p vibeshine-core --lib macos_streaming:: -- --ignored --test-threads=1
```

Test the [SDK Keychain backend](../sdk/host-plugins/README.md#macos-host-credentials)
separately. To verify live operation, pair a physical viewer, confirm
renderer and Opus submissions, quit and restart the same host with the same
database. The paired viewer should reconnect without a new approval.
