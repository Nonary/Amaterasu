# Run plugin-provided interfaces

For paired HTTPS routes, request hooks, device permissions and local resource grants, see [Extend the Moonlight client API](client-extensions.md).

## Lease an assigned display

Build the SDK [Admin consumer](https://github.com/Nonary/Streaming-SDK/blob/alpha-development/host/examples/admin_display.rs) with the `worker` feature. In its v2 manifest set `privileges.level` to `admin` and put both operations below in `privileges.required`. Sign the packaged executable. The same two entries must appear in the consumer's `grants`. This example assigns Linux Virtual-8 on card 2. Select an available connector for your own host.

```json
{
  "providers": [],
  "display": {"card":2,"connector":8,"width":1280,"height":720,"refresh_millihz":60000},
  "consumers": [{
    "package": {"id":"example.display","pinned_key":"publisher.pem","signature":"display.sig","executable":"display.worker"},
    "grants": [
      {"interface":"vibeshine.display","major":1,"operation":"prepare"},
      {"interface":"vibeshine.display","major":1,"operation":"release"}
    ]
  }]
}
```

On Windows run `vibeshine-module-state list-display-targets` in the desktop session. Use one returned object as `display`. It includes the device name, monitor interface, current mode and `allow_temporary_mode: false`. Keep that setting to prohibit mode changes. An explicit temporary mode needs a separate review. Omit the Linux UID/GID configuration.

Run `review-interfaces DATABASE SESSION.json`, inspect the exact output and mode, approve the matching record [locally](module-state.md#approve-a-signed-worker) with `decide-permissions`, then use `run-interfaces DATABASE SESSION.json`. Changes to the graph, including the assigned output or timing, require a new review. Only the host can select a display. The worker receives a lease tied to its channel and no capture authority. Release, revocation or channel loss starts cleanup. The display engine controls when the resource is reusable.

Embedders can bind one trusted provider through `SessionInterfaces::register_display_adapter`. Give each assignment a stable resource ID and change it whenever the assignment changes. Reserve before changing the device, honor cancellation and schedule restoration through `ProviderContext::defer_cleanup`.

## Run a signed Linux encoder

Publish `vibeshine.encoder/1` with the SDK worker API and sign the complete worker executable under its module ID. Supply an operator-owned configuration to `vibeshine-core encode-check DATABASE --provider CONFIG`. Add `--synthetic` for a CPU frame or use the saved Virtual Screen source for DMA-BUF input. The package paths are relative to the configuration file. A root host also needs a `worker_account` with the approved non-root UID and GID. The optional `media.encoder` grant selects the render node and installed libraries available to the worker.

```json
{
  "package": {
    "id": "my.encoder",
    "pinned_key": "encoder.pub",
    "signature": "encoder.sig",
    "executable": "encoder-worker"
  }
}
```

The check reports the actual selected provider and backend. When the configured worker is unavailable, Vibeshine can open a verified compatible built-in. An embedder can pass the same configuration to `vibeshine_core::encoder::register_signed` before adding the built-ins. The host verifies package identity and scopes device access. The SDK moves frames and encoded bytes over the private media channel. [Encoder worker contract](https://github.com/Nonary/Streaming-SDK/blob/alpha-development/host/src/encoder/worker.rs)

### Enable playback

On Linux, build the [FFmpeg worker](../crates/vibeshine-core/examples/ffmpeg_worker.rs) with `cargo build --release --locked -p vibeshine-core --example ffmpeg_worker` or supply a compatible SDK provider. Package it with this declaration and sign the resulting package under the ID in the configuration.

```json
{"version":2,"drivers":[],"privileges":{"level":"user","required":[{"interface":"vibeshine.worker","major":1,"operation":"encoder"}]}}
```

The FFmpeg example also needs `media.encoder.libraries` in the operator configuration. Select the installed FFmpeg library names required by that binary. The [test fixture](../crates/vibeshine-core/src/tests/remote_sessions/worker_playback.rs) derives them from its ELF dependencies. A software worker can omit the render node.

1. Run `vibeshine-module-state review-encoder DATABASE CONFIG.json` as the deployment account. Verify the package, account and resources before approving the **playback video encoder** record under **Plugins → Permissions**. Diagnostic approval does not authorize live frames.
2. Set `VIBESHINE_ENCODER_PROVIDER` to that configuration's absolute path and start the host. Each PLAY considers this provider before built-ins within the selected codec and backend policy. A fully qualified backend preference identifies one provider. PyroWave and Windows retain their built-in routes. Built-in capability checks still determine advertised profiles.
3. Revoke from the same page to retire the worker. The host can recover through a compatible approved route. An explicit requirement can limit recovery. Replace the package only after verifying the new publisher and artifact, review again and restart to pick up the new bytes. Unset the variable and restart to remove the route.

### Qualify a custom GPU processor

On Linux, `ProcessorConfig::review` binds a signed User package with required `process` to one source ID, account, frame size and i915 render node. Rotate the ID on reassignment. `ProcessorConfig::open` establishes a persistent worker. Keep one input and output pair outstanding, wait for real completion and discard the dedicated surfaces after use. A process may retain descriptors until exit. Never lend it pooled capture textures. This fixture is independent of normal PLAY. Run `python3 crates/module-state/tests/hardware_processor.py /dev/dri/renderD129` with the intended Intel render node and a non-root test account.

## Run a general interface session

For signed v2 packages, [review the complete graph](module-state.md#approve-a-signed-worker) before starting it. Each worker needs its own approval. An outbound call must be declared in the package, configured in the caller's grants and approved for that role. A missing required layer keeps its operations unavailable. A refused provider leaves independent providers available.

A session can also designate exact operations as local-approval-only with a top-level `admin_operations` list. For example, `"admin_operations":[{"interface":"example.display","major":1,"operation":"create"}]` makes this operation unavailable to User and legacy workers even if a caller's ordinary grants include it. An Admin request also needs the normal caller grant. Keep privileged side effects behind trusted adapters that validate the resource and caller. User and Admin approvals grant no blanket OS access.

The host binds approvals to the exact session configuration bytes. Re-run `review-interfaces` after editing the file, including formatting changes. The same registered provider and layer names can appear in multiple deployments with different scopes.

A host session owns a registry of operator-approved providers. Each signed provider gets its own process and keeps its state for that session. User and Admin providers run in the sandbox. A fixed [third-party Root provider or layer](module-state.md#approve-a-third-party-root-plugin) requires an explicit `"execution":"root"` registration and its own locally approved startup pin. For embedding, pass the trusted startup options to `RootTrust::parse_prefix`, then supply the result to `Pairing::with_root_trust` before configuring workers or to `session_config::load_with_trust`. The default loader accepts no native pins. The host checks the signed executable, its configured interface ID and major version before registering it. Multiple major versions can coexist. The host rejects a duplicate registration for the same ID and major. Consumers run in separate sandboxes with a private state channel, which also carries interface calls.

For a working example, build the host and the independent SDK example packages:

```sh
cargo build --locked -p vibeshine-module-state --bins --examples
cargo build --manifest-path sdk/host/Cargo.toml --locked --workspace
python3 crates/module-state/tests/plugin_interfaces.py target/debug/vibeshine-module-state \
  sdk/host/target/debug/example-display-provider sdk/host/target/debug/example-display-consumer
```

The example creates and releases in-memory display handles. The integration test creates temporary publisher keys, signs both executables, registers the provider, and invokes the consumer through the operator command. Each provider process serves one interface. Each consumer can call multiple providers. The SDK includes the [typed client, provider and consumer](https://github.com/Nonary/Streaming-SDK/blob/alpha-development/host/examples/plugin-interfaces).

Use `Worker::run_with_context` for a one-shot state worker or consumer. A supporting host receives the operation result before supervising cleanup. Interface providers and layers can register partial-start rollback with `publish_with_context` and `wrap_with_context`. A package whose replacement must wait for process exit can include `"reuse":"after_process_exit"` in its signed manifest. The host applies that condition to all versions of the verified publisher and module identity. [Lifecycle and recovery contract](network-lifecycle.md#reuse-and-recovery-within-a-running-host)

## Configure an installed provider

Keep the session configuration and public key pins under operator control. Sign each module using its own ID and the complete worker artifact. Package paths below resolve relative to the configuration file. The consumer receives only the grants alongside its verified package. [Worker signing guide](module-state.md#sign-and-run-a-native-worker)

```json
{
  "providers": [{
    "interface": "example.virtual-display",
    "major": 1,
    "package": {
      "id": "sample.provider", "pinned_key": "provider.pub",
      "signature": "provider.sig", "executable": "example-display-provider"
    }
  }],
  "consumers": [{
    "package": {
      "id": "sample.consumer", "pinned_key": "consumer.pub",
      "signature": "consumer.sig", "executable": "example-display-consumer"
    },
    "grants": [
      {"interface": "example.virtual-display", "major": 1, "operation": "create"},
      {"interface": "example.virtual-display", "major": 1, "operation": "release"}
    ]
  }]
}
```

Run `vibeshine-module-state run-interfaces /path/to/private/state.sqlite /path/to/session.json` as the service account. On Linux a root host running any sandboxed worker must also set the top-level `worker_account` to an operator-selected dedicated non-root UID and GID, for example `{"uid": 1001, "gid": 1001}` when those are the assigned IDs. The Linux launcher clears supplementary groups and switches the real, effective and saved IDs before entering Bubblewrap. It verifies the selected credentials before starting the sandbox. Sandboxed Linux workers have a private network namespace and receive the verified image and private IPC. The host owns the database and network lifecycle. The interface grant authorizes one provider operation. The worker account needs OS permission to open any selected encoder device.

Embedded Linux and Windows hosts construct a `SessionInterfaces` per session, register their selected signed providers and call `run_consumer` for each signed consumer. The example CLI runs consumers in configuration order. Dropping the registry closes each provider’s RPC channel. A cooperative provider can release resources on EOF. The host stops an overdue process and retains a reaper for it. The host binds the verified publisher and module identity to each call. Providers use that identity when checking access to their own handles.

Provider startup and each dispatched call have a five-second IPC deadline. Concurrent calls to a busy provider return `Busy`. A transport or framing failure retires that provider for the session and returns `Unavailable`. Other providers stay available. A failed operation is local to its caller. Stream policy and RTSP enforcement remain with the [trusted host adapter](network-lifecycle.md).

Providers can use `worker::publish_with_context` to register cleanup steps or start a bounded SDK helper. The handler runs on its original thread. A cleanup failure during EOF, startup rollback, or a consumer's final release logs a warning and allows the session lifecycle to continue. [Provider cleanup cycle](network-lifecycle.md#provider-cleanup-cycle)

SDK 0.3 uses version 3 provider and layer handshakes. Rebuild older packages. Providers and consumers settle each call with a disposition and carry changed outcomes on the reply. The SDK also reports their explanation through the worker logger. The host reads diagnostics separately from interface calls and attaches the verified worker identity. Core queues these records for its disk-backed log. A provider must explain a refusal even when its typed reply is a successful transport result such as `false`. [Plugin logging](https://github.com/Nonary/Streaming-SDK/blob/alpha-development/host/README.md#log-a-plugin-failure)

For a provider timeout, look for `operation=interface.retire`. Its warning identifies the interface and call, its reason names the timeout, and its outcome tells you that this provider is unavailable for the rest of the session. The interrupted call may already have taken effect. A consumer that selects a replacement records that choice separately. If provider registration fails during startup, the operator log explains why the session stopped before consumers ran.

## Compose services, hooks and events

The [SDK examples](https://github.com/Nonary/Streaming-SDK/blob/alpha-development/host/README.md#share-a-typed-method) use `Method<I, O>`, `Router`, `Hook<I, O>` and `Topic<T>`. A [working fixture](../crates/module-state/tests/fixtures/extensions.rs) calls identical Rust handlers through a signed layer, first in a worker and then as a trusted built-in. See [Moonlight session hooks](session-hooks.md) for the ready-to-run controller example.

Use `access` on an individual provider or layer to let it call other services or use ordinary private state. These fields are optional. Without them the host grants neither. This example lets a provider read and publish one topic, discover its visible interfaces and invoke a hook with one participant.

```json
{
  "access": {
    "private_state": true,
    "grants": [
      {"interface":"vibeshine.catalog","major":1,"operation":"list"},
      {"interface":"vibeshine.events","major":1,"operation":"publish.example.level.v1"},
      {"interface":"vibeshine.events","major":1,"operation":"read.example.level.v1"},
      {"interface":"vibeshine.hooks","major":1,"operation":"example.scale.v1"},
      {"interface":"example.math","major":1,"operation":"double"}
    ]
  }
}
```

On the session object, alongside `providers`, declare the corresponding topic and hook. Register the `example.math` provider separately. One-shot consumers take `grants` directly on their entry.

```json
{
  "topics": [{"name":"example.level.v1","capacity":16}],
  "hooks": [{
    "name":"example.scale.v1",
    "timeout_ms":100,
    "participants":[
      {"interface":"example.math","major":1,"min_minor":0,"operation":"double"}
    ]
  }]
}
```

The registry reserves these version-one interfaces. Its catalog lists only granted operations and omits routes with missing required layers. Discovery does not guarantee a provider will accept a later call.

| Interface | Operation | Behavior |
| --- | --- | --- |
| `vibeshine.catalog` | `list` | Page through visible descriptors in ID and major order with `catalog::discover`. |
| `vibeshine.hooks` | Hook name | Request a broadcast or chain. The host checks the hook grant and every configured participant grant before entering the first layer. |
| `vibeshine.events` | `publish.<topic>` or `read.<topic>` | Publish or read a retained JSON event. The broker assigns the source and sequence. Readers keep independent cursors. |
| `vibeshine.session` | `current` | Read the host snapshot when the graph has a registered session monitor. |

Each hook has one to eight distinct ordinary operations. Participants follow configuration order and share a 1–5,000 ms dispatch deadline. Each input or contribution can contain up to 2,048 JSON bytes. A broadcast delivers the original input to every participant. A chain advances on confirmed JSON contributions, skipping reported failures and invalid JSON. The host validates the envelope and returns separate results with their own decisions. Validate the application schema in each handler. A timed-out operation may still have taken effect. No automatic replay occurs.

A registry supports 64 hooks and 32 topics. Each topic retains 1–64 events of up to 8,192 JSON bytes each. A cursor behind the retained window reports how many earlier records were evicted. The log starts empty with each registry. A long-lived registry may serve multiple PLAY attempts. Include an ID in the data when consumers must distinguish them.

### Compose a registry in Rust

Create a `SessionInterfaces` with the host's network authority and optional settings database. Register packages with `register_with_access` and `register_layer_with_access`. The host binds calls on the worker's private connection to its verified publisher and signed module ID. On that connection, `state::worker::private()?` implements both `Services` and the ordinary state API. A layer forwarding with `next` keeps the original caller even when that layer has called a dependency.

To expose a trusted Rust implementation of the same versioned interface, use `register_builtin(owner, interface, major, grants, factory)`. The factory gets a `ProviderContext` and a scoped `Arc<dyn Services>`. Return the same `Router` you would publish in a worker. The host checks the configured interface and major and installs the same layer and grant checks. The router stays on its own thread. A timed-out call keeps that provider busy through its actual return. Other providers can still serve requests.

Use `Grant::method`, `Grant::hook`, `Grant::read` and `Grant::publish` to derive grants from the shared declarations. `Participant::method` keeps the required minor version. Register all providers, layers, hooks and topics before dispatch. `activate` publishes the completed routes to dependencies. A built-in caller created by `builtin(owner, grants)` or a call to `run_consumer` activates them automatically. With active dependency handles, the registry rejects further route changes. An outbound call during initialization returns `Unavailable`. Cycles into an occupied endpoint return `Busy`. Each independent outbound call is subject to its own grants. An operator installing the live graph can use `Pairing::with_session_interfaces` to attach its monitor before activation.

## Stack plugins on individual calls

Add `layers` to a provider entry in the operator configuration. The first matching entry receives the call first. This example lets a signed plugin intercept only `create` on the configured virtual-display interface.

```json
{
  "layers": [
    {
      "package": {
        "id": "sample.display-overlay",
        "pinned_key": "overlay.pub",
        "signature": "overlay.sig",
        "executable": "display-overlay"
      },
      "operations": ["create"]
    }
  ]
}
```

A typed layer can use `layer::wrap_method` for one declared method or `layer::handle_method` inside a multi-operation wrapper. `next.original()` preserves additive fields on the input and returning the original response preserves the downstream bytes and decision. For the raw API, a layer executable calls `vibeshine_sdk::interfaces::worker::layer::wrap(descriptor, handler)`. The handler receives the original caller, operation, payload and a single-use `next`. Forward unchanged with `next.call(request.payload)`, encode a new input before forwarding, transform the reply after forwarding, or return an encoded reply directly. To replace the entire provider, configure the replacement package as the provider. [SDK layer API](https://github.com/Nonary/Streaming-SDK/blob/alpha-development/host/src/interfaces/worker/layer.rs)

The host checks the consumer's operation grant before entering the stack. Forwarding retains the authenticated caller and operation. Each layer runs with its own media grants. Its descriptor must cover the configured operations, major and provider minor version. Up to eight distinct layers can wrap an operation. The stack shares the existing five-second call deadline. A broken layer channel retires that instance for the session. Calls that reach the retired instance return `Unavailable`. Other operations continue on their own routes. If a required layer driver is unavailable or the layer worker cannot complete startup, discovery omits the affected operations and direct calls to them return `Unavailable`. Other granted operations on that provider remain usable. An announced descriptor that disagrees with the operator's configuration fails registration.

For per-frame capture and encoding, build a typed hook stack on the provider thread. The capture worker hands the owned frame directly to the encoder. [Native capture hooks](https://github.com/Nonary/Streaming-SDK/blob/alpha-development/host/src/hooks.rs)

## Supply an isolated encoder

On Linux, enable the SDK's `worker` feature and call `vibeshine_sdk::encoder::worker::publish` with your `EncoderProvider`. Verify the package with the operator-pinned public key and construct `SignedEncoderProvider::with_network` with the intended worker account, `WorkerMedia`, and the embedding host's `NetworkHost`. Register the result as an encoder provider in the ordinary session registry. A worker receives media only on that encoder route. The `encoder` device grant below lets the operator authorize a specific GPU when required. [Encoder worker SDK](https://github.com/Nonary/Streaming-SDK/blob/alpha-development/host/src/encoder/worker.rs) · [Host adapter](../crates/module-state/src/interfaces/encoder.rs)

The host checks the `vibeshine.encoder` interface and major version for each isolated process. Control messages carry operation settings and typed results. The private media channel carries CPU frame bytes, DMA-BUF descriptors and acquire fences, and encoded access-unit bytes. It bounds CPU frames at 128 MiB and access units at 64 MiB. The provider owns accepted frame references through its final read. A busy response leaves the submitting host with the original frame. A broken exchange retires only that worker and returns its local failure to the host's encoder selection policy.

Encoder protocol 1.4 lets the host request a control reply that carries any fallback or degradation alongside `Applied`. Use `EncoderSession::control_reported` to supply the reason and effect, such as sending a keyframe when reference invalidation fails. The worker also accepts the original request format and sends replies compatible with encoder protocol 1.3 and earlier.

## Observe Virtual Screen capture from an isolated worker

An operator can supply a separate list of signed capture observers to `vibeshine-core capture-check DATABASE --hooks CONFIG`. An embedding host can pass the same configuration to `VirtualScreenModule::start`. Package paths are relative to the configuration file. Use regular files for the configuration, pinned key, raw signature, and executable. The configuration limit is 256 KiB, the PEM key limit is 4 KiB, and the executable limit is 128 MiB. An Ed25519 signature is exactly 64 bytes. A root host must set the same dedicated unprivileged `worker_account` used by the interface runner.

```json
{
  "hooks": [{
    "id": "sample.capture-observer",
    "pinned_key": "observer.pub",
    "signature": "observer.sig",
    "executable": "capture-observer"
  }]
}
```

Enable the SDK `worker` feature and call `vibeshine_sdk::interfaces::capture_observer::publish` with a handler for `Observation`. Both phases carry an attempt number and the selected connector. The after phase reports frame metadata, no fresh frame, or provider failure. Observers receive no pixels, native handles, raw HDR metadata, provider errors, or media capabilities. A reply acknowledges receipt. Vibeshine keeps source selection and the frame result on the native capture path. Register and read the observer's own settings before capture with `settings::worker::register` and `settings::worker::reader`. [SDK observer contract](https://github.com/Nonary/Streaming-SDK/blob/alpha-development/host/src/interfaces/capture_observer.rs)

The host loads the first four configured packages. Each observer can declare host-checked requirements in its package's `drivers` list. A missing required driver skips that observer. The sandbox starts with a 250 ms handshake deadline. Before notifications follow configuration order and after notifications use reverse order. Each phase shares a two-millisecond IPC budget across the remaining observers. Keep callbacks brief and use a bounded SDK helper for longer work. An observer that fails or misses its deadline is retired for the session while the selected source continues. Its warning explains the cause and says that notifications stop for the rest of the session. Updated workers can report a typed failure such as `Busy`. Older workers can report a generic failure. An embedder can still attach trusted in-process hooks through the typed capture layer when it needs to work with owned frames.

## Send stream packets and use a hardware encoder

Set `media` on each provider or consumer entry in the trusted session configuration. Omit it for a worker with private IPC, zero network grants and no GPU. This example authorizes one UDP video destination, one TCP destination and one GPU. A transport-only package can omit `encoder`. An encoder-only package can omit both peer lists.

```json
{
  "media": {
    "udp_peers": ["192.168.1.42:47998"],
    "tcp_peers": ["192.168.1.42:48010"],
    "encoder": {
      "render_node": "/dev/dri/renderD128",
      "libraries": []
    }
  }
}
```

A Linux worker enables the SDK's `worker` feature and opens a `network::streaming::StreamingSender` for the peer negotiated by the session. The host checks its exact IP, port and transport once per connection and keeps the Internet socket. Subsequent sends carry binary data over private IPC. Each UDP send preserves one datagram, including an empty datagram. TCP sends append bytes to the stream. Both report socket write errors. An open denial includes the host reason and audit ID. The worker chooses packet contents and send timing. Embedded hosts can use `SessionInterfaces::with_network` to share the session audit recorder. [SDK sender](https://github.com/Nonary/Streaming-SDK/blob/alpha-development/host/src/network/streaming.rs)

For hardware encoding, choose the render node for the actual GPU. The launcher checks access as the worker account and sets `VIBESHINE_RENDER_NODE` in the sandbox. For Intel and AMD PCI GPUs it provisions the installed VA-API runtime and matching drivers. For the proprietary NVIDIA driver it maps the selected PCI device to its NVIDIA device node, provisions NVENC and CUDA, and sets `CUDA_VISIBLE_DEVICES` to that GPU's UUID. The grant exposes the driver's ordinary user-mode GPU operations. The worker owns codec selection and encoder settings.

Encoder provisioning uses `ldconfig` and `readelf`. Add the system library names your plugin links or loads, such as the installed SONAME of `libavcodec`. The launcher mounts those objects and their ELF dependencies read-only. Omit `render_node` to grant only the listed libraries to a software encoder. A missing requested device or driver records an `encoder.provision` warning. The worker can still load its declared libraries for software fallback. The worker account needs read/write device access through its existing device permissions or an ACL. Launching a stream requires no elevation.

To verify a physical GPU, run the signed encode/decode test as the worker user. It needs a C compiler, FFmpeg development headers and libraries, OpenSSL and the installed hardware driver.

```sh
python3 crates/module-state/tests/hardware_encoder.py target/debug/vibeshine-module-state /dev/dri/renderD128
```

The fixture verifies the decoded frame and the host's acknowledgement of its SDK 0.3 completion. Use `--software-only` in place of the render node to test the signed software fallback on hosts without an encoder device. CI runs this fallback check.
