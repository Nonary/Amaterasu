# Stream from macOS

Run Amaterasu in the signed-in desktop session. The host saves its identity
in the user's local Keychain. Keep the same database, macOS account and
signing identity across restarts. Keep the database private. A missing or
inaccessible credential stops startup for an existing identity.

## Build and start the desktop app

Use macOS 14 or newer, Rust, Xcode command-line tools, Python 3 and Node.js.
Install FFmpeg, pkg-config and Opus for the target architecture. Check out
the pinned SDK in `sdk/`, then run these commands from the repository root.

```sh
app="$PWD/target/macos/Amaterasu.app"
bash packaging/macos/build.sh "$PWD/target/macos" "$HOME/Library/Caches/Amaterasu/controllers"
open "$app"
```

Choose a fresh output directory for each build. The script builds the
console and host, then uses the SDK to download and verify pinned
controller components. To reuse cached controller archives, set
`STREAMING_CONTROLLER_OFFLINE=1`. This setting applies only to the SDK
controller bundle. Use `--debug` for a development build and `--use-web-dist`
to reuse an existing `web/dist`.

The default ad hoc signature is for local testing. To use your own signing
identity, export `SIGN_IDENTITY` before building. The receiver retains its
upstream signature. This build does not perform notarization. Keep the
matching FFmpeg and Opus libraries installed on the Mac. See
`Contents/Resources/HostLibraries.txt` for the host's linked libraries.
Opus loads separately at runtime.

Enter the allowed viewer IPv4 addresses separated by spaces. Leave the
field empty for local testing. Use **Allow Screen Recording** and follow
the macOS prompts. Click **Start Host**, then **Open Console**. The app
uses `~/Library/Application Support/Amaterasu/host.sqlite`. Closing the
window stops the host. To run a CLI command with the packaged web assets,
use the same executable with arguments, for example
`"$app/Contents/MacOS/Amaterasu" modules list`.

### Controller setup

The app includes the signed MacUSBIP receiver for virtual gamepads.
Grant controller input to the paired viewer in the console. Under **Devices →
Controller**, choose Automatic or pin Xbox One, Xbox Series, DualShock 4,
DualSense, Switch Pro or Steam Controller. Automatic uses the family sent by
the client for each slot. Xbox defaults to Series and PlayStation defaults
to DualSense. Select DualShock 4 or Xbox One explicitly for games that
require them. Xbox 360 requests use Xbox One. An application's explicit
choice, including Automatic, overrides the host default. See the
[SDK profile table](../sdk/modules/usbip/README.md#choose-the-virtual-controller).

Leave **Use Apple GameController for Xbox** off for SDL games that use
rumble. Enable it for games that only recognize Apple GameController,
then reconnect. Xbox rumble may be unavailable in that mode. Either
choice applies to Xbox One and Series only. For native gyro and
accelerometer input, use a motion-capable client with DualShock 4,
DualSense, Switch Pro or Steam Controller selected. Xbox profiles
leave the sticks unchanged.

[Physical USB forwarding](usbip.md) is a separate opt-in. The app carries
the controller sources list and licenses under
`Contents/Resources/Controllers/notices`.

To enable [native DualSense waveform haptics](usbip.md#dualsense-audio-haptics-on-macos),
install the bundled CoreAudio driver once. Stop active streams first.
Use the same `app` path as above, adjusting it if you moved the app.

```sh
controller="$app/Contents/Resources/Controllers"
bash "$controller/manage.sh" check "$controller"
bash "$controller/manage.sh" install "$controller"
```

Installation and removal require local administrator approval and briefly
restart CoreAudio. To remove the system-wide driver, use the original
app before replacing or deleting it.

```sh
bash "$controller/manage.sh" remove "$controller"
```

## Run the CLI from a checkout

For display and system audio only, the standalone host supports macOS 13
or newer. Use the same build tools and media libraries as above.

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
STREAMING_WEB_DIR="$PWD/web/dist" target/debug/vibeshine-core serve \
    "$state/host.sqlite" --init-port 47989 192.168.1.42
```

## Connect a viewer

With no peer addresses the service listens on loopback. The console stays
on loopback even with peers configured. Use the actual ports printed by
the host. The HTTP port is the base. HTTPS uses base − 5, RTSP uses
base + 21, and video, control and audio use UDP base + 9 through base + 11.
A client can add the host directly if multicast discovery is unavailable.

1. Grant the trusted host application **Screen & System Audio Recording**
   for live capture. Restart the application if prompted. The SDK checks the
   existing grant without opening a prompt. The host never needs microphone
   access. The desktop app handles the permission request in its own UI.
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
pen, touch, HDR, PyroWave or an application frame limiter.
[Capture plugins](capture-plugins.md) can wrap the platform
source or supply their own compatible frames.

## Verify without reading the desktop

On a Mac with an active display and VideoToolbox, run the integration test
from the repository root. It opens the real pairing and encrypted RTSP
listeners on loopback. A linked capture replacement supplies generated
Core Video buffers and a decorator observes the selected source. The test
checks PLAY, then cancels the session. Audio is disabled for this check.

```sh
cargo test --locked --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-core --lib macos_streaming:: -- --ignored --test-threads=1
```

Test the [SDK Keychain backend](../sdk/host-plugins/README.md#macos-host-credentials)
separately. To verify live operation, pair a physical viewer, confirm
renderer and Opus submissions, quit and restart the same host with the same
database. The paired viewer should reconnect without a new approval.
