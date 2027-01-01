# Amaterasu

Licensed under the [GNU General Public License, version 3 only](LICENSE.md).

Amaterasu is a game streaming host for Moonlight and [Tsuki](https://github.com/Nonary/Tsuki). It’s the successor to Vibeshine and Vibepollo, built on a new Rust codebase. The SDK runtime implements GameStream, so you can keep using your Moonlight client without installing Sunshine on the host.

## Universal setup for Windows and Linux x64

| Platform | Evergreen installer |
| --- | --- |
| Windows | [AmaterasuSetup.exe](https://github.com/Nonary/Amaterasu/releases/latest/download/AmaterasuSetup.exe) |
| Linux | [AmaterasuSetup.run](https://github.com/Nonary/Amaterasu/releases/latest/download/AmaterasuSetup.run) |

Reuse the same installer to check for newer versions. **Stable** includes final releases. **Pre-Release** also includes betas. Choose **Use bundled version** for offline setup.

## Install on Windows x64

Open **AmaterasuSetup.exe** and review the private-network and driver options. Start **Amaterasu** from the Start menu on the desktop you want to stream. Open the local console to pair [Tsuki](https://github.com/Nonary/Tsuki/releases).

- **Plugins → Core module updates** changes the channel for the Windows installer and built-in SDK modules. New profiles automatically install eligible signed modules. Choose **Off** for manual checks only. The signed host has one feed per platform.
- **Plugins → Package updates** installs updates for configured packages. On Windows, open **Start → Amaterasu plugins** to [install a new signed standalone worker](docs/module-state.md#install-a-standalone-worker-on-windows). Use **Plugins → Permissions** to review, deny or revoke access.
- **Settings → Host & diagnostics → Application notification channel** controls release notices.
- New **Portable** installations enable automatic installer upgrades after a clean exit for the installing account by default. Use **Start → Amaterasu updates** to choose **Pre-Release** for betas, **Stable** for final releases, or **Off** to disable upgrades. Only [immutable releases with verified digests](sdk/modules/updates/windows/README.md) are eligible. Approve Windows elevation if prompted.

**Upgrading from Windows Beta 1–3?** Close Amaterasu and run [AmaterasuSetup.exe from Beta 4 or later](https://github.com/Nonary/Amaterasu/releases) once. Earlier installer helpers cannot complete the automatic upgrade. You do not need to uninstall or reset your module choices.

## Install on Linux x64

From the download directory, run the following as your desktop user. On SteamOS, switch to Desktop Mode first.

```sh
chmod +x AmaterasuSetup.run
./AmaterasuSetup.run
```

Setup bundles its own runtime and requires unprivileged user namespaces. Run `./AmaterasuSetup.run --check` for an offline compatibility test. Run setup again to upgrade, repair or remove the app. See the [Linux setup guide](packaging/linux/setup/README.md) for requirements.

The desktop installer shares your current session and keeps a separate profile. It does not install services or drivers. Wayland sharing needs screen sharing permission through the desktop portal.

Use the [signed Linux package and systemd units](docs/web-console.md#persistent-linux-service).
The desktop helper publishes the Wayland session separately from the user service.

## About Amaterasu

The Linux and Windows x64 packagers use the [frozen v1 launcher](docs/frozen-shell.md). It verifies the selected modules, starts the [signed host entry](crates/host-entry/src/entry.rs) and restores the previous selection if a trial fails. The SDK runtime, streaming providers, updater, console and pairing policy can change without replacing the launcher. Direct Cargo builds of `vibeshine-host` remain available for development.

You can add a [video encoder](docs/encode.md) or other plugin through the [Streaming SDK](https://github.com/Nonary/Streaming-SDK/blob/main/host/README.md) without maintaining a host fork.

PyroWave clients can [negotiate their existing wire format](docs/stream-compatibility.md) directly with the host. No additional SDK, client component or common-c patch is required.

Amaterasu was previously called Vibeshine 3.0. Existing installations keep their service names, state directories and plugin identifiers. Custom host names are preserved.

New x64 packages check the official signed host feed for their platform automatically. Open **Plugins → Core module updates** to inspect and stage a signed host release. Restart when streams are idle. Use `vibeshine-core modules list` for the active modules and hashes, `modules status` for pending changes and rollback, and `modules updater status` for the combined [feed inventory](docs/package-updates.md#core-modules).

Developers can use [isolated plugin groups](sdk/groups/README.md) with `vibeshine-core plugins peers-v1` on Linux and Windows. Each group runs only for the lifetime of that command.

## Get the source

```sh
git clone --recurse-submodules https://github.com/Nonary/Amaterasu.git
cd Amaterasu
```

After pulling changes in an existing checkout, run `git submodule update --init --recursive` to load the [Streaming SDK](https://github.com/Nonary/Streaming-SDK) revision pinned by this repository.

## Launch the web console

Core serves the Amaterasu web console over HTTPS. The Linux user service opens at **https://127.0.0.1:48990/**. Create the administrator on first use. Settings, application entries, paired devices, API tokens and remembered logins use durable State SDK storage. [Installation, launch options and HTTP API](docs/web-console.md)

## Pair a Moonlight device

On Linux, start the root-owned protected-state broker with the pairing service account’s numeric UID. On Windows, run pairing as LocalSystem or an elevated administrator. On macOS, run it as the signed-in user with access to the local Keychain. [Protected storage setup](docs/module-state.md#protected-records)

Run `vibeshine-core` as the configured account. Supply a private database path, the HTTP and HTTPS bind addresses, and the IP address of each Moonlight device allowed to connect. This example grants access to the device at `192.168.1.42`.

```sh
mkdir -p ~/.local/state/vibeshine
cargo run --locked -p vibeshine-host -- ~/.local/state/vibeshine/pairing.sqlite \
    0.0.0.0:47989 0.0.0.0:47984 192.168.1.42
```

In Moonlight, add the host by address and select it to display its four-digit PIN. The host terminal prints the requesting IP and an approval ticket. Enter the ticket and PIN together, for example `1 0385`. Each attempt requires a fresh approval. Reuse the pairing database and the protected store on subsequent runs. The pairing database holds paired client certificates. The admin-restricted store holds the host identity and TLS private key.

Applications can embed the service with `Pairing::open`, deliver tickets to a local operator interface, and submit each PIN with `Pairing::submit_pin`. Call `PairingService::bind(...)?.start()?` to run the SDK-granted HTTP and HTTPS listeners on dedicated workers. Dropping the web layer releases its listeners and cancels its outstanding pairing tickets. Embedders with their own scheduler can still use the blocking `serve_http` and `serve_https` methods. [Core module](sdk/host-runtime/crates/core/src/lib.rs)

For an existing streaming engine, use the [SDK host plugin manager](sdk/host-plugins/README.md) directly. The [standalone host](sdk/examples/host-plugins/README.md) keeps its own frame layout, codec and TCP transport. Amaterasu shares one `Pairing::plugin_manager()` between its HTTPS console, linked providers and isolated workers. The existing `plugin_settings()` accessor returns the same manager.

[Capture decorators and replacements](docs/capture-plugins.md) work through `Pairing::with_capture_plugins` on Linux, Windows x64 and macOS. On Windows and macOS, `DesktopCapture::register` can use an existing SDK manager without pairing. Keep your own source with `start_with_provider` or select the platform provider. The `capture.acquire` selector applies to future opens. A running worker keeps its provider and hooks.

For clients such as Artemis, **Plugins → Apollo Backwards Compatibility** defaults to automatic detection per paired device. You can also enable it for every client. See [Apollo compatibility](docs/apollo-compatibility.md) for invitations, permissions, clipboard, display presets, shortcuts and shared sessions.

To add independent permissions, paired routes or request hooks, see [Extend the Moonlight client API](docs/client-extensions.md). The [`vibeshine-host` features](crates/vibeshine-host/Cargo.toml) select which providers the SDK runtime enables by default. Embedders can start with plain Moonlight and install only the SDK components they need.

## Use Remote Input and Remote Monitor

After pairing, refresh the Moonlight app list. **Remote Input** sends controls while showing a black picture. **Remote Monitor** opens a private virtual screen. The default distribution enables both through the [Amaterasu remote sessions plugin](docs/remote-sessions.md). Use **Library** to hide or restore either tile, or add a named monitor profile.

## Input, capture and video

On Linux, **Plugins → Virtual Screen capture** selects a leased output from the required Vibeshine DRM driver. Settings apply when the next capture layer opens. To exercise acquisition from a presenting display, run `vibeshine-core capture-check DATABASE` as the account holding its lease. The command reports the first fresh frame's dimensions, format and presentation timestamp. [Driver installation and capture check](docs/linux-vkms.md)

Embedded sessions start the built-in provider with `pairing.virtual_screen().start(&video, observer_config, configure_hooks)`. The video provider consumes the SDK's owned Linux DMA-BUF frame, including its native format, modifier, per-plane layout and acquire fences. Keep the plane descriptors and any GPU imports alive through completion of the GPU read, then release them so the next presentation can proceed. Source selection covers the entire leased connector. The optional Virtual Screen management plugin prepares and retires the connector through that graphical session. [Virtual Screen session adapter](sdk/host-runtime/crates/core/src/capture.rs) · [SDK frame contract](https://github.com/Nonary/Streaming-SDK/blob/main/host/src/stream/dmabuf.rs)

An embedded session can start each layer independently. Pass a factory to `InputLayer::start` and `VideoLayer::start`, then pass the capture factory and a reference to the video layer to `CaptureLayer::start`. Each factory opens its backend on the thread that processes operations and releases the backend. The SDK's `InputProvider`, `CaptureProvider` and `VideoProvider` traits are the in-process adapter contracts. The capture and video providers agree on an owned frame type, which can carry a native surface and its synchronization metadata. [SDK provider contracts](https://github.com/Nonary/Streaming-SDK/blob/main/host/src/stream.rs)

Submit control events with `input.submit(event)` and request frames at the session cadence with `capture.request_frame()`. Both return a completion receipt. A full input queue returns `Busy` before accepting the event, so the caller can retain it and retry in order. Capture can acquire the next frame while video encodes the previous one. Their handoff moves the frame directly between workers, and a busy encoder bounds how far capture can run ahead. A provider error returns to the session owner with its original cause for fallback assessment. [Host layer API](sdk/modules/host/layers/src/stream_layers/mod.rs) · [Threading and recovery tests](tests/stream_layers.rs)

Plugins can wrap individual input, capture and encode calls. Build a `CaptureHooks` stack in the capture factory and return `hooks.wrap(provider)`. For example, an outer hook can draw the cursor on whichever frame an inner capture plugin supplies. Each hook can call the next handler once, change the result, or supply a replacement frame. The same API accepts owned native surfaces. [Capture composition example](https://github.com/Nonary/Streaming-SDK/blob/main/host/src/hooks.rs)

For optional background work, pass the scoped logger and factory to the layer's `start_with_context` constructor. Use `ctx.spawn_helper` for a bounded FIFO mailbox and `ctx.defer_cleanup` to register release actions during acquisition. The host cancels helpers on stop and supervises cleanup on the original provider thread. [Provider cleanup cycle](docs/network-lifecycle.md#provider-cleanup-cycle)

The console's **Check capture** action acquires a Virtual Screen frame on demand. On Linux, the managed `serve` command also exposes the paired **Desktop** streaming profile.

### Stream a Windows desktop

Start the host in the Windows session that presents the desktop. Run
`vibeshine-core.exe drivers check` or open **Plugins → Drivers** to check
the optional virtual display and controller drivers. Ordinary Moonlight
connections support keyboard input, relative and absolute mouse positions,
and VHF controllers. **Force gamepad #1 always connected** can keep the
first controller attached while the application is paused. See
[Windows desktop streaming](docs/web-console.md#windows-desktop-streaming)
for model selection, display requirements and limitations.

### Stream a Mac desktop

Start `vibeshine-core serve DATABASE PEER_IP` in the signed-in session.
[Mac setup](docs/macos.md) covers Keychain persistence, local consent,
app selection and pairing. Use H.264 SDR and stereo audio for the first
connection. Keyboard and mouse control require Accessibility permission.
The Mac uses an active physical display and omits Remote Monitor.
For separate Windows desktops, the experimental [multiuser plugin](crates/multiuser/README.md)
launches games as the signed-in desktop user. Use `-Mode vhf` on each desktop for
session-bound Xbox Series controllers, or USB/IP for wired DualSense reports. A second desktop using the same remembered Steam login
[starts Steam in Offline Mode](crates/multiuser/README.md#windows-profiles-and-steam).
The optional `sdl` profile helps compatible games keep player one when another desktop joins.

### Stream the Linux Virtual Screen

1. Start the protected-state and capture brokers and select a connector under **Plugins → Virtual Screen capture**. Enable **Virtual Screen management** to lease and configure a dedicated output on launch. For an existing presenting lease, use **Check capture** and `encode-check` to verify it. [Virtual Screen setup](docs/linux-vkms.md)
2. Give the non-root Core account access to `/dev/uinput` and make sure the compositor accepts its virtual keyboard and mouse. Start `vibeshine-core serve DATABASE PEER_IP`. Core picks another port group when a required socket is occupied. Use the HTTP port printed at startup as the base. On a LAN, permit the allowed peer to reach the base and base − 5 over TCP, base + 21 over TCP for RTSP, and base + 9 through + 11 over UDP for video, control and audio. Allow UDP 5353 for multicast discovery.
3. Find **Amaterasu** in Moonlight, or add the host by IP address and its HTTP port. Pair and open **Desktop** or a game saved in the web console’s Library. Select H.264 SDR, stereo audio and the desired resolution and refresh rate. An externally prepared connector must already be presenting that mode. Other paired clients with viewing permission can choose **Resume** to join the active game. See [shared sessions and media ports](docs/remote-sessions.md).

On Linux, **Force gamepad #1 always connected** in a compatible Moonlight client attaches an Xbox-compatible virtual player-one controller before the app starts, even with no physical pad present. With host controller input enabled, disconnecting to the app shelf releases held controls without removing the virtual device. Resuming reuses it; quitting the retained app removes it. The forced slot uses standard controls rather than native DualSense features. Other controller slots remain tied to the stream.

For PyroWave streaming, select PyroWave in a [compatible client](docs/stream-compatibility.md) and configure the host's pinned native library as described in [PyroWave setup](sdk/modules/host/encode-pyrowave/README.md). Enable the `pyrowave` setting and use a compatible GPU and Virtual Screen capture route. The Linux Moonlight session can offer 8-bit and 10-bit PyroWave in 4:2:0 and 4:4:4 after encoder qualification. HDR also requires an HDR-capable display and usable captured HDR metadata. PyroWave requires substantial bandwidth. Use a suitable wired network and the client's calibration to select a total wire bitrate.

Desktop sound comes from the Linux output monitor through PulseAudio or PipeWire’s PulseAudio service. Install `parec` and the libopus runtime and run Core as the graphical session user. Enable **Stream audio** in the console. To stream a dedicated game sink, set **Virtual sink** to its PulseAudio sink name and route the game’s sound there. Core uses the saved virtual sink first, then the saved audio sink. With both fields empty it uses the default output monitor, or the monitor named by `STREAMING_AUDIO_MONITOR_SOURCE`. If capture becomes unavailable, video and input continue while Core retries audio.

## Encode a test frame

The backend guide lists supported routes, build dependencies, and hardware qualification. [Encoder backends](docs/encode.md)

On Linux, run `vibeshine-core encode-check DATABASE` against the configured Virtual Screen while it is presenting and leased to the core account. Add `--hooks CONFIG` to run the configured capture observers or `--provider CONFIG` to try an approved signed encoder. On Windows x64 combine `--provider CONFIG` with `--synthetic` for a signed CPU check. On any supported build, `vibeshine-core encode-check DATABASE --synthetic` exercises the same encoder session with a deterministic CPU frame. The command defaults to H.264. Select HEVC, AV1 or PyroWave with `--codec`, and use `--output FILE` to save the coded bytes for an independent decoder. The command reports the selected backend, geometry, keyframe and timing. [Signed encoder configuration](docs/plugin-interfaces.md#run-a-signed-encoder)

An embedding session can register an approved encoder through `streaming_host_services::encoder::EncoderRegistry` and add the built-ins with `streaming_host_core::encoder::register_builtin`. Call `pairing.encoder().start(&registry, negotiated_config, &mut request)` with the trusted request target. The module reads the committed encoder selection, adapter and tuning when opening. When the stream becomes active, call `encoder.activate(session)` with its managed session target. On Linux, `pairing.virtual_screen().start_encoder(&encoder, observers, configure_hooks)` hands owned DMA-BUF leases to the selected encoder. [Encoder SDK](https://github.com/Nonary/Streaming-SDK/blob/main/host/src/encoder.rs) · [Fallback and enforcement rules](docs/network-lifecycle.md#when-does-a-reason-justify-blocking)

## Plugin-provided SDK functions

[Client protocols](docs/client-extensions.md) can supply pairing and launch links, device and application settings, paired APIs and negotiated stream controls. The [fork capability review](docs/client-forks.md) separates tested effects from routes that still need platform services.

[Extend a Moonlight session](docs/session-hooks.md) with a signed Linux worker or a trusted Rust plugin. Observe application and transport changes, recommend an encoder or controller profile, and install native capture, encoder, input, feedback and audio hooks. The [controller profile](https://github.com/Nonary/Streaming-SDK/blob/main/host/examples/session_hooks.rs) and [configuration](https://github.com/Nonary/Streaming-SDK/blob/main/host/examples/session_hooks.json) are a starting point.

Signed native plugins can publish versioned interfaces and call other providers through typed Rust client crates. The Linux host routes calls over private worker channels and checks each operation against the caller's session grants. [Run signed providers and consumers](docs/plugin-interfaces.md) · [Write a plugin interface](https://github.com/Nonary/Streaming-SDK/blob/main/host/README.md#publish-functions-other-plugins-can-call)

## Plugin state

Native workers can save versioned records through the SDK’s `StateStore`. The host verifies the worker signature and gives its isolated process a private channel bound to its publisher and module ID. Core uses a built-in namespace for paired devices. Modules with a separate protected grant use `ProtectedStateStore` for credentials. [Writing and running stateful modules](docs/module-state.md)

## Network decision contract

The architecture invariants cover SDK-mediated RTSP refusal, hard failure versus core fallback, and Logging SDK diagnostics for every user-visible plugin failure decision. The lifecycle guide gives worked examples and the review criteria for new plugins and services. [Architecture invariants](docs/network-lifecycle.md#architecture-invariants)

Amaterasu alone decides whether a reported failure is critical enough to reject or end a stream. A plugin can warn and allow safe defaults, or decline its fallback and request failure when it can explain which requirement the fallback would violate. Every application-controlled rejection or abnormal termination requires a registered reason, host-verified evidence, and an audited policy decision. Components receive a `Reporter` bound to one target and origin.

1. The adapter registers a request or session and supplies its enforcement callback. The host generates a target identity scoped to the lifetime of the process.
2. A component reports a condition through its reporter. It can supply diagnostic details. The host supplies the target and origin, and the reporting API captures the source location.
3. The adapter separately assesses any evidence it has verified. The [policy](sdk/host-plugins/services/src/policy.rs) selects continuation, fallback, further assessment, rejection, or termination.
4. The [authority](sdk/host-plugins/services/src/network/authority.rs) records the decision before creating a single-use authorization carrying the target, reason, and audit ID. The [executor](sdk/host-plugins/services/src/network/executor.rs) consumes the authorization and dispatches it only to the matching request or session. Later blocking assessments of the same target are audited as already enforced.

| Classification | Policy |
| --- | --- |
| Security policy | Verified authentication, authorization, encryption, or RTSP framing and deadline violations can reject a request or terminate a session. |
| Critical | Capture or encoding can block after the host accounts for every fallback and confirms that each one failed or is incompatible. |
| Warning | Continue, or use an available fallback supplied by the adapter. |
| Informational | Continue. |

Component claims about security or critical failures are recorded as warnings pending host verification. For a critical failure, a verified available candidate produces `UseFallback`. The adapter can assess its actual result later. If no fallback is verified, an incomplete inventory, an untested backend or a failure with a blank explanation produces `NeedsEvidence`. A complete empty inventory establishes that no fallback candidates exist.

### Operational fallback evidence

| Registered reason | What the adapter verifies before blocking |
| --- | --- |
| `CAPTURE_NO_VIABLE_BACKEND` | Enumerate compatible capture providers for the session's required source and format. Account for startup or recovery attempts, including capture-mode alternatives that preserve the required source. Fail only when no candidate can provide the required frames. |
| `ENCODER_NO_VIABLE_BACKEND` | Enumerate compatible encoder providers and negotiated formats. Account for viable hardware and software routes and any allowed format alternatives. Fail only when no candidate can produce the required negotiated video. |

### Audit and component capabilities

The [reason registry](sdk/host-plugins/reporting/src/registry.rs) assigns permanent machine-readable codes. An audit event contains the ID, time, policy version, target, origin and optional plugin identity, reported condition, evidence, effective classification, source location, and decision. A bounded in-memory recorder retains recent events. If it returns an error, the authority attempts an emergency write before dispatch. A recording error leaves enforcement available. The event documents the decision, and future transport adapters can separately record delivery results. Supply diagnostic text suitable for logs.

The component-facing `streaming-host-network-reporting` crate has a report-only API and no Cargo dependencies. Trusted host adapters own sockets and authoritative session state. The Rust interfaces enforce the SDK contract for cooperative code. Signed external state workers run in isolated processes on Linux. Isolated providers and consumers can send TCP or UDP stream data to approved peers and use a selected hardware encoder as an ordinary OS user. [Worker media configuration](docs/plugin-interfaces.md#send-stream-packets-and-use-a-hardware-encoder) The built-in core module provides Moonlight pairing and the Linux Virtual Screen streaming profile. Network audit events are retained in the process’s bounded recorder.

### Plugin network grants

The host pins [Streaming-SDK](https://github.com/Nonary/Streaming-SDK) at `sdk`. Run `git submodule update --init sdk` before building. The Rust package in `sdk/host` retains the name `streaming-host-sdk` for existing plugins.

The trusted loader provisions one capability per plugin with `NetworkHost::plugin_network` and hands it out as a `streaming_host_sdk::network::Network` trait object.

```rust
use std::net::{Ipv4Addr, SocketAddr};
use streaming_host_services::{NetworkHost, PluginNetworkGrants};
use streaming_host_sdk::network::Network;

fn preview_network(host: &NetworkHost) -> Box<dyn Network> {
    let loopback = Ipv4Addr::LOCALHOST;
    let mut grants = PluginNetworkGrants::default();
    grants.allow_tcp_connect(SocketAddr::from((loopback, 9900)));
    grants.allow_udp_connect(SocketAddr::from((loopback, 9901)));
    grants.allow_rtsp(SocketAddr::from((loopback, 8554)), [loopback.into()]);
    Box::new(host.plugin_network("preview", grants))
}
```

Grants default to deny and stay fixed for the capability's lifetime. Grants match the operation and literal endpoint exactly. An explicitly granted RTSP bind with port `0` lets the OS select a port. The host checks the source IP of each accepted client against the bind grant. RTSP peer admission uses IP scope, so deploy these plaintext listeners on a network whose peers the operator trusts.

The adapter assesses the grant before connecting or binding. It records the plugin, purpose, endpoint, host finding, and registered reason and returns the executor's denial receipt to the plugin. For an unauthorized RTSP peer, the request executor closes the accepted socket. The session executor closes an admitted RTSP connection after a verified invalid frame or frame I/O deadline. Ordinary EOF is informational. Socket failures produce advisory I/O audit entries.

### Verification

Amaterasu and the SDK host runtime have separate Cargo workspaces and lockfiles. From the Amaterasu checkout with the SDK submodule initialized, fetch both sets of dependencies once and run both suites.

```sh
cargo fetch --locked
cargo fetch --manifest-path sdk/host-runtime/Cargo.toml --locked
cargo test --workspace --offline --locked
cargo test --manifest-path sdk/host-runtime/Cargo.toml --workspace --offline --locked
```

The tests cover blocking codes, fallback and advisory policy, rejection and termination ordering, target binding, single-use enforcement, recording failure and dependency boundaries. Plugin networking tests use loopback TCP and UDP, including real RTSP replies, an unapproved peer, and a malformed frame that terminates its connection. Rust compile-fail tests cover access to authorization constructors and executor capabilities. [CI](.github/workflows/network-decision.yml) also checks formatting and runs Clippy.

For optional Linux browser tests, run `export STREAMING_TEST_APP_ROOT="$PWD"` from the Amaterasu checkout so the SDK can find the fixtures in `web`. See the [Apollo console checks](docs/apollo-compatibility.md#reproduce-the-two-client-checks) for browser setup.

Run `python3 scripts/check_lints.py` for strict Clippy and the project-specific
Dylint checks across the host and standalone SDK. See [lint setup, rules and
reviewed exceptions](docs/linting.md). CI verifies both compliant and deliberately
invalid examples of the rules.

Changes to blocking reasons should include policy tests and independent review of fallback evidence. New services need transport tests that exercise the authority's enforcement path.
