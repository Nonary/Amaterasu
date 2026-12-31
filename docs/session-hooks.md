# Extend a Moonlight session

Use [client request hooks](client-extensions.md#follow-a-request) to check access before authentication, dispatch, launch or cancellation. The same worker graph can also observe stream lifetimes.

Start with the [controller profile](https://github.com/Nonary/Streaming-SDK/blob/main/host/examples/session_hooks.rs) and its [operator configuration](https://github.com/Nonary/Streaming-SDK/blob/main/host/examples/session_hooks.json). By default the example asks the host to use a stick deadzone of 2,400, scale rumble to 70% and scale negotiated PCM haptics to 60%. In **Plugins → Controller profile**, edit the amplitudes and deadzone or invert the right stick Y axis. The worker reads one settings revision per launch or resume. It counts connected transports in the plugin's private store. It needs no controller handle and handles no controller packets.

| Extension point | What the plugin can do | Where it runs |
| --- | --- | --- |
| `SessionHooks::prepare` | Read negotiated settings and propose a `StreamPlan` for this PLAY | A supervised listener or signed Linux or Windows provider |
| `session::FRAME_PLAN` | Propose one bounded SDR color transform per PLAY | Signed User worker at setup, host conversion during encoding |
| [`session::processing`](#configure-user-processing) | Propose separate audio, relative mouse, gamepad and game launch settings | Signed User worker at PLAY, host applies the accepted settings |
| `SessionHooks::event` | Follow PLAY, transport and application transitions | The same listener, in queue order |
| [Isolated portable library](../sdk/host/portable/session/isolated-session.md) | Reuse v1 preparation, events and custom byte methods | Signed adapter and one library per worker |
| [Signed capture and encoder policy](#offer-encoder-hints-and-observe-capture) | Suggest encoder options or observe capture and encoded metadata | User grants checked separately |
| [Portable session library](#load-a-trusted-portable-session-library) | Suggest settings and receive events through the SDK's C ABI | A trusted listener in the host process |
| [Portable media observer](#grant-access-to-media) | Inspect selected encoder input, coded video or Opus packets | [Approved asynchronous copies](../sdk/host/portable/session/isolated-media.md) or a trusted synchronous callback |
| `session::CURRENT` | Read the current attempt, retained game, application state and revision | A granted caller on the session broker |
| `StreamHooks::application` | Attach helpers and rollback or retirement callbacks to the authorized launch | The trusted application provider thread |
| `StreamHooks::{capture, encoder, input, audio}` | Inspect, transform or replace owned frames, input events, feedback and Opus packets | The trusted provider threads |
| [Methods, layers, hooks and topics](plugin-interfaces.md#compose-services-hooks-and-events) | Add a plugin-defined API, wrap a service, request contributions or exchange notifications | A Linux or Windows registry assembled by the operator or embedder |

An unconfigured host keeps its existing behavior. The hook interfaces grant no stream admission, network or device authority. Trusted in-process code has the host's OS privileges. The host owns the launch target, codec negotiation, fallback, audit and final stream decision.

A [third-party Root provider or layer](module-state.md#approve-a-third-party-root-plugin) can use the ordinary session interfaces. The [SDK fixture](https://github.com/Nonary/Streaming-SDK/blob/main/host/examples/native_provider.rs) proposes a stick deadzone at PLAY. Revoking the plugin excludes it from future callbacks. The runtime drops its leased controller settings on withdrawal. An encoder already opened may keep running for the current PLAY. The separately leased frame, audio, input, gamepad and launch plan hooks below remain User-only.

## Load a trusted portable session library

On Linux and Windows x64, the `serve` command can load a library exporting
[`streaming_plugin_v1`](../sdk/host/portable/include/streaming_portable.h).
Choose any [SDK language binding](../sdk/host/portable/README.md#choose-a-binding).
The C++ build of Vibeshine with portable plugin support can load the same
binary on a matching OS, architecture and ABI. Both hosts need the plugin's
runtime dependencies. Vibeshine 2 calls the plugin's session preparation
and event callbacks. It supplies no broker services, device handles or
client credentials. A preference applies only when the host supports it
and the endpoint is enabled.

**Loading a library gives it the host process's full authority.** Only load
code you would ship inside the host executable. Check ABI compatibility,
callback lifetimes and thread safety. Native constructors can run before ABI
checks. Protect the service arguments, library, parent directories and all
dependencies against untrusted writes. Use the signed worker route
for packages that need approval, isolation or live revocation.

Pass a separate `--trusted-session-library ABSOLUTE_PATH` for each installed
library, after any `--trust-root-plugin` pins and before `--init-port` or
peer arguments. The default loads none. For example, a Linux service can use

```sh
vibeshine-core serve /var/lib/vibeshine2/core.sqlite \
  --trusted-session-library /usr/local/lib/vibeshine2/controller.so --lan
```

Use distinct paths without `..` components. Linux checks each component for
ownership by root or the service account and rejects links and group or
world write access. On Windows use a local drive and administrator-protected
ACLs. The loader rejects UNC paths and reparse points. It does not inspect
ACLs. Remove the argument and restart the host to retire the library.
Stop the host before replacing the library or its dependencies.

When packaging C++ Vibeshine with the [installed SDK](../sdk/host/portable/build.md),
set `-DSTREAMING_SESSION_PLUGIN=/usr/local/lib/vibeshine2/controller.so`.
On Linux the C++ host requires root ownership of the library and every
parent directory. Both hosts support stick deadzones, Y-axis inversion,
rumble scaling and negotiated PCM haptics scaling. The C++ host keeps its
own encoder selection.

Vibeshine 2 registers these listeners after signed session workers, in argument
order. Each listener has its own thread for startup, callbacks and cleanup.
All listeners share a 100 ms PLAY budget. The first valid contribution per
field wins. A load error, timeout or missing explanation skips that contribution
and leaves the other listeners usable. Logs identify the registration order
as `vibeshine-host.session.1`, `vibeshine-host.session.2` and so on.

To check an SDK build on Linux without changing a running service, compile
the [session fixture](../sdk/host/portable/tests/session_plugin.c)
and [media fixture](../sdk/host/portable/tests/media_plugin.c) once.
Pass their paths to the ignored integration tests from the host source tree.
These environment variables select fixtures only in the test executable.

```sh
fixture=$(mktemp -d)
cc -std=c11 -fPIC -shared -I sdk/host/portable/include \
  sdk/host/portable/tests/session_plugin.c -o "$fixture/controller.so"
cc -std=c11 -fPIC -shared -I sdk/host/portable/include \
  sdk/host/portable/tests/media_plugin.c -o "$fixture/observer.so"
STREAMING_TEST_PORTABLE_PLUGIN="$fixture/controller.so" \
STREAMING_TEST_PORTABLE_MEDIA="$fixture/observer.so" \
  cargo test --locked --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-core --lib portable_plugin_ -- --ignored portable_media_
```

The tests read back the plugin's session phases and measure stick values and
rumble at a simulated device behind the real Moonlight input hooks.
They compare the software encoder's H.264 bytes with and without observers,
check simulated audio packet delivery and verify a diagnostic from each source.

Existing signed worker executables can keep their worker protocol and grants.
The [signed worker bridge](portable-workers.md) demonstrates how to use
the original SDK controller example through a portable session library.

On Linux with Bubblewrap and unprivileged user namespaces, the optional
[startup check](../crates/vibeshine-host/tests/portable-linux.sh) starts
the production executable and its protected state broker in a disposable
namespace. It checks default behavior, rejected installations, diagnostics,
deferred media loading and loading a valid session library after one
without session callbacks. The [rejected library](../sdk/host/portable/tests/rejected_plugin.c)
reports a cleanup failure. The test checks that its audit ID stays
separate from the cause of the startup failure.

```sh
cargo build --locked --bins -p vibeshine-host -p vibeshine-module-state
cc -std=c11 -fPIC -shared -DVS_TEST_MEDIA_ONLY=1 -I sdk/host/portable/include \
  sdk/host/portable/tests/rejected_plugin.c -o "$fixture/rejected.so"
sh crates/vibeshine-host/tests/portable-linux.sh \
  target/debug/vibeshine-module-state target/debug/vibeshine-core \
  "$fixture/controller.so" "$fixture/rejected.so"
```

### Grant access to media

Session registration alone delivers no media. To let a trusted observer
inspect media, pass `--trusted-media-library SOURCES ABSOLUTE_PATH` in the
same group of service arguments. For example,
`--trusted-media-library coded-video,opus /usr/local/lib/vibeshine2/observer.so`
selects encoded pictures and audio. Use a single comma-separated list per
library. No sources are selected by default.

| Source | Read-only callback data in Vibeshine 2 | C++ host CMake grant |
| --- | --- | --- |
| `raw-video` | Encoder input before encoding. The view may contain CPU pixels or a borrowed native surface. | Unavailable |
| `coded-video` | Encoded access units before network packetization and encryption. | `-DSTREAMING_MEDIA_VIDEO=ON` |
| `opus` | Encoded Opus packets when the stream includes desktop audio. | `-DSTREAMING_MEDIA_OPUS=ON` |

The C++ host also requires `-DSTREAMING_MEDIA_PLUGIN=ABSOLUTE_PATH`.
It queues observations of sent packets and can drop observations under load.

In Vibeshine 2 each source gets an independent instance. Its owner thread
rechecks installation, opens the instance and handles cleanup. The
[SDK observer](../sdk/host/portable/session/media.md) starts raw and
coded video observers in parallel and allows 250 ms for startup. Retirement
runs independently and reports a warning if it takes longer than 250 ms.
Logs identify registration order, starting with `vibeshine-host.media.1`.
Never retain borrowed data, close native handles or wait on other services
inside a callback. Observations run synchronously on the provider thread.
A stalled native library can stall the provider.
Failure to open an observer or a failed callback preserves the original
media path. A new provider can try again. These choices limit what the host
passes to the library. In-process code still has the host's OS authority.

## Configure User processing

These optional hooks let a third-party worker propose settings at PLAY. The built-in audio, input, gamepad and launch providers continue running natively with the host's authority. They do not need a worker, a manifest or a package approval. When no extension is configured, they use their existing paths.

1. Build the [SDK example](https://github.com/Nonary/Streaming-SDK/blob/main/host/examples/session_processing.rs) with `cargo build --locked --manifest-path sdk/host/Cargo.toml --features worker --example session_processing`. [Package and sign](module-state.md#approve-a-signed-worker) it with the [v2 manifest](https://github.com/Nonary/Streaming-SDK/blob/main/host/examples/session_processing.manifest.json) as `example.processing`.
2. Put the signed package, publisher pin and signature at the paths in [session_processing.json](https://github.com/Nonary/Streaming-SDK/blob/main/host/examples/session_processing.json). Merge the provider and chosen hooks into the operator's graph. Set the non-root worker account on an elevated Linux host. Replace example app ID 42 with the target catalog ID.
3. Review the final graph using `vibeshine-module-state review-interfaces DATABASE session_processing.json`. In **Plugins → Permissions**, approve just the desired operations for the provider and each layer wrapping the method. Set `VIBESHINE_SESSION_HOOKS` to the absolute graph path before starting the host.

| User operation | Host effect | Example |
| --- | --- | --- |
| `audio_plan` | Scale left and right desktop PCM channels independently from 0 to 100% before Opus | 50% left, 100% right |
| `input_plan` | Scale relative mouse deltas from 1 to 200%. Each provider keeps its own fractional motion. Keys, buttons, scrolling and absolute positions pass unchanged. | 75% |
| `gamepad_plan` | Select local slots with a 16-bit mask, set a stick deadzone from 0 to 32767 and cap rumble and PCM haptics at 0 to 100%. Existing controller limits combine by largest deadzone and lowest amplitude. | Slot zero, 2400 deadzone, 60% rumble and 50% haptics |
| `launch_plan` | Set either or both SDL defaults on the authorized direct game command for this app and generation. Explicit settings take precedence. | `SDL_VIDEO_MINIMIZE_ON_FOCUS_LOSS=0` and `SDL_RENDER_VSYNC=0` |

For app 44 the example also mixes 25% of the opposite audio channel before
compression. The optional `crossfeed_percent` field accepts 0–50. Channel gain
limits still apply. The gamepad plan uses `left_stick_percent`, `right_stick_percent`,
`left_trigger_percent` and `right_trigger_percent` to reduce analog input on slot
zero. Each accepts 0–100 and defaults to 100. `swap_feedback_channels` exchanges
the low and high rumble channels and stereo haptic samples before applying the
destination caps. Other slots keep their own settings.

The graph's optional `processing.applications` list scopes all four hooks. An empty list disables them. `processing.gamepad_slots` limits the gamepad hook to a subset of slots in each stream. Bit 0 means local slot zero. A zero mask disables this hook. Omitted fields leave the corresponding scope unrestricted within existing authorizations. The review shows the configured app IDs and local gamepad slots. For more than 16 IDs, inspect the full list in the graph. Review again after changing the graph. These settings do not assign devices, change pairing permissions or restrict older `StreamPlan` and frame hooks.

Only the built-in Moonlight host requests these plans. Each method receives negotiated stream metadata. The first valid, authorized reply in registration order wins independently for each hook within the shared 100 ms PLAY budget. A worker can abstain. Unavailable or invalid contributions leave the existing endpoint usable. These four plans use metadata only. The host keeps device handles, command lines and account details local. Each sample or input permission below requires its own review.

Pause, rollback, retirement, detected worker loss and [grant withdrawal](module-state.md#granted-resources-and-revocation) invalidate live settings. After invalidation the next PCM block, pointer or controller operation uses the original behavior. Previously queued data and codec history may persist. Avoid using this feature for privacy filtering. Resume asks for fresh settings and skips launch. Reapproval requires a fresh worker activation.

The launch provider rechecks the grant after preparation. It skips external launchers, empty commands and private Windows environments it cannot inspect. Helpers, preparation and cleanup commands receive no defaults. Revocation leaves an already dispatched game and its environment alone. Games that ignore these SDL hints may behave exactly as before.

### Limit a provider or layer to selected sessions

Add `session_scope` beside `package` on a signed User v2 provider or layer in the [processing example](https://github.com/Nonary/Streaming-SDK/blob/main/host/examples/session_processing.json). This example selects one device playing app 42 on the primary stream and limits gamepad changes to local slot zero. Replace the sample fingerprint with the exact 64-character lowercase `named_certs[].uuid` from authenticated `GET /api/clients/list`. Review and approve the changed graph.

```json
{
  "session_scope": {
    "clients": ["0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"],
    "seats": ["primary"],
    "applications": [42],
    "gamepad_slots": 1
  }
}
```

The host assigns a seat from the connection role. Combine it with `clients` to distinguish devices sharing that role.

| Seat | Applies to |
| --- | --- |
| `primary`, `viewer` | Main stream or additional viewer |
| `input` | Remote Input or an input-only connection |
| `monitor-0` through `monitor-7` | Remote Monitor slot on the paired device |
| `parallel` | Connection assigned a parallel display |
| `managed` | Managed Windows desktop worker with its own configured graph. The default worker uses a temporary database and does not inherit the main host's graph or approvals. |

Specify at least one selector for a plan. Use `gamepad_slots` for controller plans, filters or reports. The sample permissions below have stricter scope requirements. Each list accepts any listed value. All specified fields and every participating layer must agree. An omitted field adds no restriction. An empty list matches nothing. Missing client or seat identity fails the corresponding check. The host checks each PLAY, including resume, before calling the workers. Client and seat identifiers stay in the host.

The processing hooks and metadata reports also retain the graph's app and slot limits. The graph and registration slot masks intersect for controller hooks. A reply selecting any unapproved slot is skipped. The [frame plan](#offer-a-cosmetic-frame-plan) uses its registration's selectors and retains its accepted matrix while the approval and PLAY remain live.

Use separate registrations for ordinary services, legacy session preparation and events. Use a scoped registration for plans and reports. The broker checks each participating layer independently.

### Review audio and controller access

On Linux and Windows, the User operations below require explicit, nonempty `session_scope.clients`, `seats` and `applications`. Each controller operation also requires a nonzero `gamepad_slots` mask. Keep these grants separate from files, networking and unrelated services. Changing the selection requires a new review. See the [SDK registration and limits](../sdk/host/sandbox-host.md).

| Operation | Effect on the selected PLAY |
| --- | --- |
| `pcm_observe` | Read post-effect 48 kHz stereo before Opus. |
| `pcm_filter` | Read and replace equal-length stereo packets before channel limits. |
| `gamepad_observe` | Read translated controller state, buttons and axes after the paired input check. |
| `gamepad_filter` | Suppress selected button presses. Releases, axes, presence and other slots pass through. |
| `haptics_observe` | Read rumble and negotiated stereo haptics after limits. This grants no actuator access. |

**Desktop audio may include other applications.** The app selector identifies a stream and cannot isolate its audio. Treat the publisher and its private storage as sensitive. Avoid recording samples.

The host collects approved observer leases before asking plugins for synchronous PLAY decisions. A slow plan can time out while an independent observer continues receiving events. The host checks each source, session, and grant again before delivery. Revoking one observer leaves independent approvals in place.

The host applies up to eight approved PCM filters in graph and participant order. A graph that requires sole access sets `processing.exclusive_pcm_filter` and declares a single filter. A conflict skips the chain. Active filtering adds 10 ms of buffering. The audio thread uses the matching original packet when a result misses its deadline. It discards queued contributions from a revoked grant. Observers run independently and may miss reports under load.

Run `python -B scripts/check_signed_samples.py` from the Amaterasu checkout to test the signed worker with synthetic data. On Linux add `--pulse` for private device-free capture and independent Opus decoding. See the [audio test dependencies](../sdk/host/sandbox-host.md#filtering-desktop-pcm-before-opus).

## Automatic playback access

In **Plugins → Permissions**, **Automatic** means the sandbox can run a
local playback feature without a separate approval step. Expand the entry
to see its scope or choose **Revoke** to stop it.

Eligible signed User workers can process CPU frames or combine local audio,
frame and encoder plans with capture and encoder metadata reports.
The host remembers the choice across plays for the same publisher, plugin,
account, application and source scope. Each playback still needs a live
source and a matching session ID and generation. A new playback cannot
reuse a retired frame buffer.
For example, a color filter can change the picture without access to your
files or network. Additional requests, including optional access and device
controls, still go through review. The host checks the signed package and
the selected deployment on activation.

## Process approved CPU frames

Use the [signed CPU processor](../sdk/host-plugins/cpu-processor.md) for a worker that
needs a complete packed BGRA8 SDR frame. The trusted host integration selects the
source and calls `Config::review_for` followed by `open_for` after approval. Bind
the approval to the application, source, dimensions, session and PLAY generation.
Invalidate the live source on pause or desktop change.

| Access | Input available to the worker | Use of returned pixels |
| --- | --- | --- |
| Read | Active pixels without row padding | Discarded |
| Write | Zeroed image | Replace the current image |
| Transform | Active pixels without row padding | Replace the current image |
| Generate | Zeroed image with host-selected timing | Return a candidate for a separate host-owned output slot |

In the trusted `StreamHooks::encoder` implementation, give `attach_desktop` the
encoder hooks, actual stream IDs and a short timeout within the frame budget.
It consumes the processor. Mismatched sessions and synthetic approvals cannot
attach. The synchronous hook leaves the original intact on failure. For
asynchronous use, submit one image and poll `try_take` on a processing thread.
Generation uses `generate` separately. The stock encoder hook does not create
additional transport slots. No processor is selected automatically.

## Offer a cosmetic frame plan

1. Build the [SDK example](https://github.com/Nonary/Streaming-SDK/blob/main/host/examples/frame_plan.rs) with `cargo build --locked --manifest-path sdk/host/Cargo.toml --features worker --example frame_plan`. [Package and sign](module-state.md#approve-a-signed-worker) the executable and [manifest](https://github.com/Nonary/Streaming-SDK/blob/main/host/examples/frame_plan.manifest.json) as `example.color`.
2. Supply the package, detached signature and publisher pin at the paths in [frame_plan.json](https://github.com/Nonary/Streaming-SDK/blob/main/host/examples/frame_plan.json). Set an explicit non-root worker account for a root Linux host. Review with `vibeshine-module-state review-interfaces DATABASE frame_plan.json`. Check the exact deployment under **Plugins → Permissions** and approve it if pending.
3. Set `VIBESHINE_SESSION_HOOKS` to the absolute graph path before starting the host. If other hooks are enabled, merge the provider and hook into the existing graph and review the changed graph.

Only Moonlight can request the reserved hook. The provider and each participating layer need the User `frame_plan` grant. Missing grants, invalid replies and timeouts skip the contribution. The first valid matrix in registration order wins within the shared 100 ms PLAY budget. Revocation stops future use of the leased matrix. An encoder may need to reopen to clear a conversion setting. Already processed images cannot be recalled. Resume requests a fresh plan.

The example mixes each SDR picture halfway toward red. The CPU hook transforms owned RGBA8 or BGRA8 pixels once, preserving alpha, padding and timing. Linux can fuse the matrix into selected DMA-BUF conversions. See [encoder coverage](encode.md). Unsupported inputs keep their colors. Remote Input keeps its blank handshake. A cosmetic hook cannot enforce redaction.

## Offer encoder hints and observe capture

Follow the [SDK policy worker guide](../sdk/host/sandbox-host.md#plans-and-reports)
and merge [encoder_policy.json](../sdk/host/examples/encoder_policy.json) into
the existing session graph. Replace the example app IDs with the intended
ones. Each provider and participating layer must have the matching User grant.

| Session hook | Operation on `streaming.worker/1` | Delivery |
| --- | --- | --- |
| `session.encoder_plan.v1` | `encoder_plan` | Optional low latency, intra refresh or one quality rectangle per contribution during PLAY setup |
| `session.capture_observe.v1` | `capture_observe` | Frame geometry and timing, idle or failed capture |
| `session.encoder_observe.v1` | `encoder_observe` | Metadata for completed coded pictures |

The host chooses the codec, encoder and capture source. Unsupported hints
can be skipped. Regions apply to one submission at a time, with up to 16
per picture and QP changes limited to ±12. Revocation stops the leased hints.
Report queues are bounded, lossy and independent of frame processing. Windows desktop reports require an eligible interactive account and the
Default desktop. Reports retire when that desktop source changes. These
grants never deliver pixel buffers, coded bytes or native handles.

## Delegate an exclusive launch to a worker

Declare a [`ClientFeature` with an `ExclusiveLaunch`](../sdk/host/src/session.rs) and supply a `session::WorkerFactory` with the SDK’s `json` feature. The [SDK host runtime](../sdk/host-runtime/session-providers.rs) installs the feature with `with_client_feature`, then calls `with_session_worker` with its verified module ID, the registered namespace, the worker capability and the factory. A second host with its own pairing can skip delegation entirely. See the [paired client tests](../sdk/host-runtime/crates/core/src/tests/tsuki.rs) for both cases.

The host calls the factory after authorizing and reserving the target. It passes the opaque device ID, negotiated dimensions and validated device preferences. Return one `WorkerChannel` that exchanges opaque messages with that instance. Respect the supplied timeout and fill the host’s empty reply buffer. The host handles decoding, erasure, authorization, resume and cleanup. The [Multiuser plugin](../sdk/host-runtime/crates/multiuser/src/linked.rs) verifies its private pipe and supplies its controller. The worker has no access to the parent’s protected store.

## Register a Windows desktop backend

Launch policy, per-client bindings and job limits use the existing [Windows application interfaces](../sdk/host/src/application.rs). Use `StreamHooks` for preparation and input, `client::Protocol` for device fields and `with_device_status` for discovery. These are independent of worker delegation. Select the trusted implementation in the distribution manifest and bind its callbacks in the distribution when rebuilding the host.

The distribution groups these callbacks with [host-owned provider slots](../sdk/host-runtime/crates/core/src/windows_providers.rs) and calls `Pairing::register_windows_providers`. Each launch policy, client factory, controller backend and job limiter has one owner per pairing configuration. `Provider::Managed` claims all four together. The factory binds the worker, pad and limiter to the verified client on each connection. The host retains an unbound controller guard until that succeeds.

A trusted launch owner can supply SDK `DesktopLaunchOptions` through `register_windows_providers_with_options`. By default the host verifies the interactive profile and tries to center each owned window once during the first eight seconds. A provider can request bounded retries and fitting a fullscreen window to the verified monitor. A provider already running as the intended standard user can select `DesktopProfile::CurrentProcess` and name additional environment defaults. The host checks integrity and elevation before launching commands and rejects this selection alongside a per-client factory.

Registration checks the entire group before installing callbacks. On a conflict the error identifies the resource, selected module and requester. The previous group stays intact. Resolve conflicts in the distribution before opening streams. Inspect the selection with `windows_provider_owners()`. Ordinary `with_stream_hooks` filters still wrap the selected provider in registration order.

Older individual setters remain available. A legacy claim appears as `<legacy>` and prevents a conflicting named group from installing. A legacy setter cannot replace a named owner. Two legacy setters retain their historical precedence with a warning on competing registrations. Migrate the whole group together for atomic selection. A provider slot gives no extra OS privilege. See [performance checks](plugin-performance.md).

## Review a signed v2 session hook

Build `session_hooks` with the SDK's `worker` feature for the target OS. The controller example needs the following declaration in the [signed package](module-state.md). Keep the matching `access` block in [session_hooks.json](https://github.com/Nonary/Streaming-SDK/blob/main/host/examples/session_hooks.json).

```json
{
  "version": 2, "drivers": [], "reuse": "after_process_exit",
  "privileges": {"level": "user", "required": [
    {"interface":"streaming.worker","major":1,"operation":"state"},
    {"interface":"streaming.worker","major":1,"operation":"settings"},
    {"interface":"streaming.session","major":1,"operation":"current"}
  ]}
}
```

Run `vibeshine-module-state review-interfaces DATABASE session.json` under the deployment account. Approve the exact worker in **Plugins → Permissions** and start the host with `VIBESHINE_SESSION_HOOKS` pointing to that same file. Windows requires this reviewed route. Omit `worker_account` and use a standalone Windows executable. To run the signed integration test, set `VIBESHINE_TEST_SESSION_WORKER` to the built SDK example's absolute path and run `cargo test --locked --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-core --test session_worker`.

## Try the signed example on Linux

Use the [Linux worker prerequisites](module-state.md#isolation-boundary). From the host checkout, build the ordinary binaries and the example from the pinned SDK. The following development setup creates a throwaway signing identity in its own directory and keeps the signing key outside the operator configuration. For a deployment, pin the publisher's public key independently and keep the signing key on the publisher's machine.

```sh
cargo build --locked -p vibeshine-host -p vibeshine-module-state --bins
cargo build --locked --manifest-path sdk/host/Cargo.toml --features worker --example session_hooks
broker="$PWD/target/debug/vibeshine-module-state"
demo=$(mktemp -d)
mkdir "$demo/operator"
cp sdk/host/examples/session_hooks.json "$demo/operator/session.json"
cp sdk/host/target/debug/examples/session_hooks "$demo/operator/worker"
openssl genpkey -algorithm ED25519 -out "$demo/development.key"
openssl pkey -in "$demo/development.key" -pubout -out "$demo/operator/plugin.pem"
"$broker" signing-input example.controller "$demo/operator/worker" > "$demo/message"
openssl pkeyutl -sign -rawin -inkey "$demo/development.key" -in "$demo/message" -out "$demo/operator/plugin.sig"
"$broker" run-interfaces "$demo/check.sqlite" "$demo/operator/session.json"
```

The last command verifies the package and starts the configured providers. This example has no one-shot consumer. The command exits after startup and does not simulate a stream. To exercise the callbacks without a live desktop, run `cargo test --locked --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-core --test session_worker`. The test signs the compiled example in a temporary directory, checks caller rejection and the proposed plan, reads the SQLite counter independently and verifies a new settings revision on the same process.

For a [configured pairing service](web-console.md), pass the absolute path in `VIBESHINE_SESSION_HOOKS` to `vibeshine-core serve`, keeping the service's normal database and peer arguments. For example, set `VIBESHINE_SESSION_HOOKS="$demo/operator/session.json"` in the environment of a test host running as the same non-root account. A Linux root service must select an explicit non-root `worker_account` in the JSON. Use trusted, regular configuration and package files. Package paths are relative to the JSON file. Remove the variable to disable the group on the next start.

The host reads up to 1 MiB of JSON and constructs the graph once at startup. The workers and topics persist across launches for the lifetime of that graph. The live configuration rejects one-shot `consumers`. Invalid signatures or invalid graph configuration disable this optional group and generate a warning. Missing driver dependencies use the existing provider and required-layer rules. The host continues to serve other requests.

## Read state without subscribing

On Linux and Windows x64 a client protocol, extension or dialect graph already has a session monitor. A signed provider with an explicit `streaming.session/1 current` grant can call `session::CURRENT.call(host, &())` using the [worker connection](https://github.com/Nonary/Streaming-SDK/blob/main/host/examples/session_hooks.rs). The host records PLAY, pause and release even when the graph declares no session callbacks. Reading the snapshot does not require private storage or a dummy listener.

This snapshot follows the primary session, with one active attempt and one retained slot. Concurrent viewers, input connections and separate monitors still get their own lifecycle events. Starting or releasing them leaves the primary revision alone. A selected protocol needing its paired caller's connected streams can declare [a granted read](client-fork-gaps.md#reconcile-a-callers-live-streams). It cannot enumerate participants, identify the requesting peer, select a specific game or authorize a transition. A grant to the worker does not confer permission on a paired device. Use a separate device policy and caller-relative facts for a peer response.

## What a listener receives

The operator lists ordinary provider methods under `session.prepare.v1` and `session.event.v1` in the `hooks` array. Either hook can be omitted. The host grants `builtin:moonlight` these hook calls and exactly their configured participants. `session::worker::publish` verifies that caller before executing either callback. The worker's own outbound grants are separate. The example needs `streaming.session/1 current` for its read-only check and `access.private_state` for the counter.

The [SDK contract](https://github.com/Nonary/Streaming-SDK/blob/main/host/src/session.rs) describes every field. `StreamInfo` reports the requested mode, app ID, codec, color, bitrate, audio and controller capabilities. It omits peer identity, addresses, keys and application commands. Negotiated capabilities do not establish that a physical device or a fallback provider is available.

1. After a valid primary PLAY claims a slot, the host publishes `Preparing` to the snapshot. Each listener gets its plan request before its `Preparing` notification. All plans share a 100 ms wait. A nearly expired PLAY skips planning. Configure a shorter broker timeout for `session.prepare.v1` to leave headroom for dispatch.
2. The host merges confirmed plans in registration order. The first valid suggestion wins for each field. Set unused fields to `None`. Rumble and PCM amplitudes accept 0–100 percent. Stick deadzones accept 0–32,767. Inversion is independent for each Y axis. Controller settings stay disabled when the host has disabled the device. An encoder preference can reorder automatic standard-codec candidates. It cannot require a backend or override saved selection, adapter checks, PyroWave or verified fallback.
3. `Activated` follows the successful PLAY write. `Connected` follows the first usable media and authenticated control connection. A failed PLAY or interrupted resume produces `Aborted`. The host keeps the previous paused game through an unsuccessful reattachment.
4. `Paused` retains the application or desktop. A resume keeps `session_id` and uses a fresh `generation`. On a successful reattachment, the new generation takes responsibility for final release. `Ended` signals release, including quitting a paused session. IDs are process-local.
5. Application notifications identify the original launch generation even after a resume. They report startup, launch acknowledgement or failure, unavailable status, confirmed successful or unsuccessful exit, and retirement. An unavailable status never proves exit. Retirement signals the start of cleanup. It can arrive after a session has ended.

A listener owns a 32-entry queue. Its callbacks execute serially outside session locks. Each configured signed graph is one listener. Different listeners can progress independently. A missed deadline drops the late plan. An event may be skipped on overload, and an in-flight call may still have side effects. Avoid automatic retries. Read `CURRENT` to reconcile state and use the snapshot revision to detect changes. A snapshot may already describe a later phase. Application effects should be idempotent by session, and connection effects by generation.

## Embed trusted code

Build the `Pairing` value before sharing it with the service. Chain `with_session_hooks(listener)` and `with_stream_hooks(factory)` to install [native plugins](https://github.com/Nonary/Streaming-SDK/blob/main/host/README.md#customize-a-moonlight-session). On Linux or Windows, use `with_session_workers(path, host)` to load the same operator configuration or `with_session_interfaces(graph)` for a programmatically composed `SessionInterfaces`. Let the latter attach its monitor and activate the completed graph. A graph that already published its dependencies cannot accept another registration.

Native registrations use the SDK callback mediator. A linked discovery probe can use `with_mediated_client_feature` with `Callback::Capability`. Revoking the probe removes its suggestion and keeps its exclusive selector reserved. The standard helpers select the session or stream entry points. To narrow them, create `streaming_security::callbacks::Callbacks` for this registration and pass a clone to `with_mediated_session_hooks` or `with_mediated_stream_hooks`. For example, select only `Callback::Audio` for an audio filter. Calling `revoke()` on the retained handle skips later callbacks, including installed media handlers. Queued session work checks again on the listener thread and before merging a plan. Cleanup runs even after withdrawal. Media handlers use an atomic lease check. Running native code still shares the host's privileges.

Native registrations use the SDK callback mediator. A linked discovery probe can use `with_mediated_client_feature` with `Callback::Capability`. Revoking the probe removes its suggestion and keeps its exclusive selector reserved. The standard helpers select the session or stream entry points. To narrow them, create `streaming_security::callbacks::Callbacks` for this registration and pass a clone to `with_mediated_session_hooks` or `with_mediated_stream_hooks`. For example, select only `Callback::Audio` for an audio filter. Calling `revoke()` on the retained handle skips later callbacks, including installed media handlers. Queued session work checks again on the listener thread and before merging a plan. Cleanup runs even after withdrawal. Media handlers use an atomic lease check. Running native code still shares the host's privileges.

Use `with_session_hook_factory(&logger, factory)` when a listener must open
on its callback thread. The factory receives a scoped `ProviderContext`.
The [runtime loader](../sdk/host-runtime/src/portable.rs) uses this
entry point for trusted portable libraries.

A native factory receives the negotiated `StreamInfo` and scoped `ProviderContext`. It installs synchronous hooks on the provider thread. The application factory runs after the host reserves the target and retains the original scope across pauses. Device factories run again when their providers reopen. An initialization panic discards that factory's incomplete group. Register cleanup immediately when acquiring a resource. For capture and encode, honor frame ownership, acquire fences and the negotiated output format. For input and feedback, preserve controller identity. For audio, keep the Opus duration and capture clock. Never wait for network or disk on a media callback. Use [scoped helpers](../sdk/host/README.md#provider-helpers-and-cleanup) for bounded background work.

See the [session tests](../sdk/host-runtime/crates/core/src/moonlight/extensions/tests.rs) for a complete registration, pause and resume sequence, stalled callbacks, partial installation, controller effects and application rollback. The [encrypted PLAY test](../sdk/host-runtime/crates/core/src/tests.rs) verifies that an unconfirmed plan cannot replace the host's capture assessment or the response sent to the peer.
