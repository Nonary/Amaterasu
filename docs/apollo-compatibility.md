# Apollo Backwards Compatibility

The bundled [Apollo plugin](../sdk/modules/host/apollo-compat/src/lib.rs) speaks the [Apollo 0.4.6 protocol](https://github.com/ClassicOldSong/Apollo/blob/v0.4.6/src/nvhttp.cpp) used by clients such as [Artemis](https://github.com/ClassicOldSong/moonlight-android). It uses the same host identity, paired certificates, Library, capture and encoding providers as Moonlight. There is no second host or extra pairing port.

The Linux distribution can also [select an independently signed replacement](client-extensions.md#configure-a-distribution) or run ordinary Moonlight. See [integration tests](#integration-and-coverage) and [remaining upstream differences](#scope-and-remaining-differences).

## Connect a client

1. Leave **Plugins → Apollo Backwards Compatibility → Activation** on **Automatic per client**. Select **Enabled for all clients** for a client that waits for the host to advertise extensions. **Disabled** turns off the extensions. Reconnect after changing launch settings.
2. Pair using the normal Moonlight PIN or open **Pair → Pair with an Apollo invitation**. Choose **Create Artemis QR code** and scan it, or tap **Open in Artemis** on the device. Check that the address is reachable from the device. The port defaults to the running Moonlight HTTP listener. You can edit both fields for a different network. For manual entry, choose a passphrase and enter it with the four-digit PIN on the client.
3. In **Devices**, open the paired device and expand **Apollo access and commands**. Grant only the actions this device needs. Clipboard and server commands start off. **Plugins → Use Apollo permissions for new pairings** opts into granting the first device all supported permissions, including clipboard and shortcuts, and later devices list and view access. Existing device grants stay intact.
4. Refresh the client's app list. [Vibeshine Remote Input and Remote Monitor](remote-sessions.md) come from the default distribution’s separate session menu provider. Enable **Offer Remote Input and Terminate** only for clients that need the additional legacy Apollo controls. Where the titles coincide, the Apollo entries carry a **(compatibility)** suffix. The legacy input ID sends a blank initial picture and no desktop audio. Its Terminate control requests a quit, including when the client has already sent a cancel.

Automatic mode recognizes Apollo request fields such as `appuuid`, `virtualDisplay`, `scaleFactor`, fractional refresh rates, invitation pairing, text clipboard requests and encrypted command packets. A model name together with both request identifiers can select the extended discovery reply before launch. That hint alone never persists or establishes identity. The host remembers distinctive use against the authenticated certificate in the State SDK. Forgetting the device removes the marker.

Each QR code contains a new random passphrase and PIN. Manual passphrases stay out of links. Anyone with the code can use the invitation. Only the latest invitation works and it expires after three minutes or one use. Hiding a code only removes it from the page. The device still completes the signed pairing exchange and proves possession of its certificate over TLS.

**Allow new pairings** and **Advertise host on the LAN** default to on. Both apply host-wide, including ordinary Moonlight and when Apollo extensions are disabled. Switching off pairing closes pending exchanges and invalidates outstanding invitations. Existing devices remain paired. Switching off discovery withdraws the record and stops the mDNS publisher on the next service refresh, normally within one minute. The publisher stays off across restarts. Clients can still connect by address.

## Access and commands

Device permissions apply to the device even when it uses ordinary Moonlight or compatibility is disabled. Launch includes viewing, resuming and quitting. Viewing permits joining a running application. A list-only device cannot start a stream. Input grants are independent. The host checks input during delivery and releases held input when access changes. Removing viewing and launching access stops that device's connection. **Disconnect** targets a single connected device.

| Setting | What happens |
| --- | --- |
| **Devices → Mouse and scroll / Touchscreen / Pen and eraser** | Absolute mouse coordinates, up to ten simultaneous screen contacts and pen input use the active desktop. Touch and pen have separate grants. Linux requires access to uinput. Windows needs the synthetic pointer APIs for touch and pen. Controller touchpads use the controller route. |
| **Devices → Controller** and **Library → Controller for this application** | An application can keep the host preference, disable controllers, follow the client or request a controller family. The device still needs a controller grant. Linux uses the existing virtual controller providers. Windows uses the Vibeshine virtual gamepad driver, version 2 of its protocol. macOS uses the [signed MacUSBIP receiver](module-state.md#macos-provisioning) to present an Xbox One, Xbox Series, DualShock 4, DualSense, Switch Pro or Steam Controller. See [model selection](macos.md#controller-setup). |
| **Devices → Write host clipboard / Read host clipboard** | A paired client with a live stream can POST or GET UTF-8 text at `/actions/clipboard?type=text`. Each direction has a separate grant. The limit is 1 MiB. The service needs the interactive clipboard on Windows or a working Wayland, X11 or KDE Klipper helper on Linux. |
| **Plugins → Server commands** | Define names and commands in display order. Grant **Run server commands** per device. Discovery exposes names only. Encrypted control message `0x3000` selects a zero-based index from the list pinned for that connection. The host accepts one byte or [Artemis's four-byte payload](https://github.com/ClassicOldSong/moonlight-common-c/blob/ad329b240f18826f320ce6a99226b36354b86b59/src/ControlStream.c#L2053-L2064) with three zero padding bytes. Changing a shortcut cannot redirect an old index to a new command. |
| **Devices → On connect / On disconnect** | Enable commands for this device and allow them in the application. These actions belong to a single connection. Remote Input does not run application commands. |
| **Plugins → Global resume and pause commands** and **Library → Apollo compatibility** | Global actions precede application actions unless excluded. Pause runs when the last viewer leaves a resumable application. Resume runs when the first viewer returns. A new launch does not count as a resume. |

Only enter commands you trust. The host runs local commands under its own account without requesting elevation. A client never supplies executable text. Launch and transition commands receive private `APOLLO_*` and `SUNSHINE_*` environment variables including the app, client dimensions and frame rate. **Round FPS for Sunshine scripts** affects only the Sunshine value. An unsupported action or helper failure produces a warning and leaves unrelated operations available.

## Applications and displays

Apollo discovery includes `Permission`, `currentgameuuid`, display readiness and command names. The application list carries stable `UUID` and ordered `IDX` fields alongside the ordinary numeric IDs. The built-in tiles provide [distinct covers](../sdk/modules/host/apollo-compat/assets/tiles.svg). Library entries keep their own artwork. In **Library**, sort by **Configured order**, then use an application's **More actions** menu to move it up or down. **Save alphabetical order** replaces the custom order after confirmation. Other sort choices only change the console view. Use **Preserve app order on older clients** only if a client sorts by title and ignores the index. A device can opt out.

Use **More actions → Open in Artemis** or **Download .art shortcut** to launch a Library entry by UUID. Pair the host first. For compact host IDs, shortcuts use the exact host name saved in Artemis. Choose a unique host name and refresh exported shortcuts after renaming the host. [Artemis validates UUIDs and uses `appid=-1` for UUID shortcuts](https://github.com/ClassicOldSong/moonlight-android/blob/v20.2.6/app/src/main/java/com/limelight/ShortcutTrampoline.java#L405-L442). The host accepts this sentinel only alongside a valid Apollo app UUID. A cached numeric ID cannot redirect a UUID launch to a different known application.

To prepare a game before a client connects, choose **More actions → Start on host** in **Library**. The first paired connection attaches to the running application. **Close on host** ends the application and disconnects its viewers. Use **Devices → Disconnect** to remove just one viewer.

In the Library editor, use **Apollo compatibility** to select a virtual display, choose a stable display identity on Windows, override render scale, configure transition commands or quit on the last disconnect. A configured desktop preset can omit its executable. The device's saved display mode and virtual display preference also apply. An application scale other than 100 takes precedence over the client's scale. The stream keeps its negotiated resolution. A provider that cannot scale may use an unscaled route with a warning.

The **Virtual Display** tile requires a ready host provider. On Windows the display engine must support owned virtual monitor leases. On Linux the host uses the configured Virtual Screen session. Compatibility does not install drivers or manufacture HDR capability. Display requests can carry fractional rates as decimal Hz or millihertz. The display, capture and encoder providers determine which modes can stream. An encoder that uses subsampled color may require even dimensions.

Three optional display settings default to off and apply to Apollo launches. Remote Input requires no display. Viewers keep the original session's output.

| Setting | Effect |
| --- | --- |
| **Headless mode** | Requires a virtual output for desktops and applications even when the client sends `virtualDisplay=0`. A required virtual display never falls back to capturing a physical screen. |
| **Double virtual display refresh rate** | Requests 119.88 Hz for a 59.94 FPS launch, for example. Encoding, physical display requests and command FPS retain their original rates. If Linux cannot prepare the doubled mode it retries the base rate before dropping HDR or scaling. Windows can use a verified monitor at its observed refresh with a warning. |
| **Isolate the Windows virtual display** | Places an owned monitor at the bottom corner of the rightmost display so the screens share no edge. The existing primary and other monitors keep their positions. Borrowed displays stay in place. If Windows declines placement the host warns and verifies the lease again before capture. |

**Limit encoding to the launch refresh rate** is on by default. With Artemis Warp mode, the host keeps the original refresh rate and restores the bitrate for the higher rate the client advertises. Turn the setting off to let the encoder use a supported decoder rate instead. The display retains its launch mode. The standard video profiles keep their 100 Mbps cap. Audio uses the host's stereo profile.

The original session owns the application and display. Additional viewers use the same display and local audio policy with their own negotiated media, input grants, keys and tokens. On Windows, adding `virtualDisplay` to a resume request cannot switch a paused ordinary Moonlight desktop between physical and virtual displays. Resume with the original type or omit the flag. When another viewer is still connected, the host keeps the shared display.

Up to three additional viewer or Remote Input channels can coexist with the primary session. Each uses three additional UDP ports assigned at reservation and returned in RTSP SETUP. Allow these flows on the streaming network. Devices behind one IP must finish negotiation one at a time. A device can own one channel at a time. If Remote Input is the only running application, a viewer can resume it for as long as its owner remains connected.

## Controllers

Ordinary Moonlight and Apollo sessions share the [Windows VHF controller provider](web-console.md#windows-desktop-streaming). Each stream checks the paired device's current grant before applying a control or forwarding feedback. Only the primary connection can retain player one across a pause.

**Forward controller rumble** defaults to on. Turning it off suppresses ordinary low and high motor feedback on new Apollo connections. The host keeps polling the device and forwards other supported effects, including lightbar changes.

On Windows, the host asks the installed driver which controller profiles it supports before advertising the controller grant. Each client has its own controller slots. The driver can present Xbox One, Xbox Series, DualShock 4, DualSense or Switch Pro controllers. A request for Xbox 360 uses a supported Xbox profile with a warning. It does not create an XUSB device. Touch, motion, battery status, rumble, lightbar and adaptive trigger support depend on the selected profile and client. The Windows driver route does not carry PCM haptics.

## Integration and coverage

The [host adapter](../sdk/host-runtime/crates/core/src/client.rs) registers the Settings SDK schema, resolves paired policy and binds operations to the active stream. [Session hooks](session-hooks.md) observe lifecycle transitions. The host owns [admission, audit and enforcement](network-lifecycle.md#moonlight-streaming-session). The plugin cannot issue a network denial or close another stream directly.

The provider now declares the proof field, transcript, QR and shortcut formats, identity and display aliases, identifying actions and legacy ordering preference through SDK 0.4. The [isolated archive check](../scripts/check_client_sdk.py) rebuilds this plugin without any host source dependency. See the [fork review](client-forks.md) for adjacent capabilities and limitations.

The [client extension guide](client-extensions.md) explains how to select the signed Apollo worker, run other providers alongside it or build a distribution without Apollo. The clipboard is a separately granted [desktop service](../sdk/modules/host/desktop-clipboard/src/lib.rs).

The [protocol tests](../sdk/modules/host/apollo-compat/src/tests.rs), [paired HTTPS and RTSP tests](../sdk/host-runtime/crates/core/src/tests/apollo.rs), [encrypted control tests](../sdk/host-runtime/crates/core/src/moonlight/media/tests/apollo.rs) and [console test](../web/e2e/apollo.spec.ts) exercise different boundaries. The [controller tests](../sdk/host-runtime/crates/core/src/moonlight/input/vhf/tests.rs) exercise the SDK input and feedback hooks against a simulated driver. They cover two clients reporting the same controller number, idle polling, failed releases and recovery from malformed replies.

### Scope and remaining differences

The compatibility references are [Apollo v0.4.6](https://github.com/ClassicOldSong/Apollo/releases/tag/v0.4.6) and [Artemis v20.2.6](https://github.com/ClassicOldSong/moonlight-android/releases/tag/v20.2.6). The comparison also covers the client-facing changes through [Apollo adc5c5a](https://github.com/ClassicOldSong/Apollo/compare/v0.4.6...adc5c5a0bd80831ce495434bb16aee2cd4175fb8) and [Artemis c5cf27f](https://github.com/ClassicOldSong/moonlight-android/compare/v20.2.6...c5cf27f4dc822db0e863c4691e7a70c74bea977a).

| Area | Host behavior and qualification boundary |
| --- | --- |
| Virtual displays and HDR | Windows uses the installed Sunshine driver and Linux uses Virtual Screen. The plugin does not install SudoVDA, switch the entire desktop's primary display or move other monitors to reproduce an [Apollo layout](https://github.com/ClassicOldSong/Apollo/blob/v0.4.6/src/platform/windows/virtual_display.cpp#L912-L982). Native hardware validation needs a signed driver, capture device and HDR-capable panel. |
| Access and commands | Apollo's first-device permissions are opt-in. The host masks unavailable device features, preserves existing grants and runs commands under the host account. Requests for elevated commands are rejected at save time. |
| Clipboard and files | Paired live clients can exchange UTF-8 text. Binary clipboard and file transfers are unavailable. The corresponding [Apollo control handlers](https://github.com/ClassicOldSong/Apollo/blob/v0.4.6/src/stream.cpp#L1037-L1053) are placeholders. |
| Streaming and administration | Vibeshine owns encoder qualification, codec and channel limits, installation, tray behavior and process lifetime. It retains verified fallback and admission checks even when an Apollo installation would ignore an encoder probe failure. The plugin does not import Apollo identities, keys or configuration. |

### Reproduce the two-client checks

The optional [receiver tests](../sdk/host-runtime/crates/core/src/tests/apollo/receiver.rs) use two separately launched [Moonlight Common C receivers](../sdk/host-runtime/crates/core/tests/windows_moonlight_codec_oracle.c). Remote Input checks the decoded black frame, text transfer between paired clients and a targeted disconnect. Windows also checks a shared non-black desktop, different stream sizes and an owner reconnect while the guest continues viewing. Device qualification still needs a physical client, the installed drivers and the target capture and input providers.

On Linux, set `MOONLIGHT_COMMON_C` to a separate Moonlight Common C source directory with its matching `enet` and `nanors` submodules. The receiver uses internal headers, so build the archive and receiver from the same revision. From the host checkout, run on a disposable test system with CMake, Ninja, OpenSSL development files and FFmpeg installed.

```sh
client=$(realpath "${MOONLIGHT_COMMON_C:?Set MOONLIGHT_COMMON_C to the client source directory}")
out=$(mktemp -d)
cmake -G Ninja -S "$client" -B "$out" -DBUILD_SHARED_LIBS=OFF \
  -DCMAKE_BUILD_TYPE=Release -DCMAKE_POLICY_VERSION_MINIMUM=3.5
cmake --build "$out"
cc -DHAS_SOCKLEN_T -I "$client/src" -I "$client/enet/include" -I "$client/nanors" \
  sdk/host-runtime/crates/core/tests/windows_moonlight_codec_oracle.c \
  "$out/libmoonlight-common-c.a" "$out/enet/libenet.a" \
  -lcrypto -lssl -lm -pthread -o "$out/receiver"
export VIBESHINE_TEST_MOONLIGHT_CODEC_ORACLE="$out/receiver"
export STREAMING_TEST_FFMPEG="$(command -v ffmpeg)"
codex-project-build cargo test --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-core --lib --offline --locked \
  tests::apollo::receiver -- --ignored --test-threads=1
```

On Windows, point the same environment variables at the Windows receiver and FFmpeg executables and run the test on a disposable desktop with visible content. Use `cargo test` directly on machines without the project build helper. The receiver tests use a private clipboard. The separate `desktop_clipboard_roundtrip`, `paired_clipboard_route_roundtrips` and [`notes_uses_the_separate_desktop_clipboard`](../sdk/host-runtime/crates/core/src/tests/client_protocol/text.rs) tests write to the desktop clipboard. Run these only in an isolated desktop session with `STREAMING_DISPOSABLE_CLIPBOARD=1`.

### Exercise the Artemis command sender

For the Android client's native wire format, use [Artemis Common C ad329b2](https://github.com/ClassicOldSong/moonlight-common-c/tree/ad329b240f18826f320ce6a99226b36354b86b59) or [c999436](https://github.com/ClassicOldSong/moonlight-common-c/tree/c999436858471dfefa7617af3b7dc03ec1644ce4) with [ENet 115a10b](https://github.com/cgutman/enet/tree/115a10baa1d7f291ff5b870765610fd3b4a6e43c). Both revisions include Reed-Solomon sources. Set `MOONLIGHT_COMMON_C` to that checkout and use a fresh output directory. The test starts Remote Input from a UUID shortcut and invokes the second command through the actual encrypted client. It checks the file written by the command, decodes the single black picture and verifies graceful disconnection.

```sh
client=$(realpath "${MOONLIGHT_COMMON_C:?Set MOONLIGHT_COMMON_C to Artemis Common C}")
out=$(mktemp -d)
cmake -G Ninja -S "$client" -B "$out" -DBUILD_SHARED_LIBS=OFF \
  -DCMAKE_BUILD_TYPE=Release -DCMAKE_POLICY_VERSION_MINIMUM=3.5
cmake --build "$out"
cc -DHAS_SOCKLEN_T -DVIBESHINE_TEST_ARTEMIS -I "$client/src" \
  -I "$client/enet/include" -I "$client/reedsolomon" \
  sdk/host-runtime/crates/core/tests/windows_moonlight_codec_oracle.c \
  "$out/libmoonlight-common-c.a" "$out/enet/libenet.a" \
  -lcrypto -lssl -lm -pthread -o "$out/receiver"
export VIBESHINE_TEST_MOONLIGHT_CODEC_ORACLE="$out/receiver"
export STREAMING_TEST_FFMPEG="$(command -v ffmpeg)"
codex-project-build cargo test --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-core --lib --offline --locked \
  tests::apollo::artemis_native_command -- --ignored --test-threads=1
codex-project-build cargo test --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-core --lib --offline --locked \
  tests::apollo::receiver -- --ignored --test-threads=1
```

To check the console on Linux, run `export STREAMING_TEST_APP_ROOT="$PWD"` from the Amaterasu checkout so the runtime tests can find the browser fixtures. Build the web app, set `STREAMING_WEB_DIR` to its output directory and `CHROMIUM_PATH` to the browser executable. Set `VIBESHINE_TEST_ZBAR` to the path of `zbarimg` to independently decode a rendered QR screenshot. Run `codex-project-build cargo test --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-core --lib --offline --locked tests::apollo::console_in_browser -- --ignored`.
