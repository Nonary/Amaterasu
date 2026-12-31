# Private state for native modules

The [SDK host manager](../sdk/host-plugins/README.md) owns per-plugin state, signed worker admission, settings and updates. The [runtime’s module-state crate](../sdk/host-runtime/crates/module-state/) re-exports this API and implements the operator commands, saved log policy and protected service configuration. Amaterasu exposes those commands through the `vibeshine-module-state` executable. The default SDK build for independent hosts leaves that protected service disabled.

The host binds each external state grant to the worker’s approved Ed25519 public key and module ID. The publisher signs a domain-separated message containing the worker ABI version, module ID, and SHA-256 digest of the worker artifact. This digest covers the executable and any appended driver manifest. The operator supplies the pinned public key from trusted configuration. The private signing key stays with the publisher.

A new signed release under the same key and ID sees the same records. Two modules from one publisher have separate records. Another publisher using the same module ID also starts with an empty store. Key rotation creates a new identity and requires an explicit data migration to inherit an old store. The operator can stop a worker and use the host's `purge` command to remove its records. Exiting, disabling, or replacing the executable retains them.

## Write a worker

Enable the SDK’s `worker` feature. A native executable obtains its handle with `WorkerState::stdio()`. Reserve stdin and stdout for the state channel. The SDK supplies byte operations, optional typed JSON helpers, literal prefix listing, and an atomic batch with value preconditions. A successful write has committed to SQLite. Retry a read-modify-write when its precondition returns `StateError::Conflict`. Use a schema version in your own data for migrations. [Runnable worker example](https://github.com/Nonary/Streaming-SDK/blob/main/host/examples/state_worker.rs)

```rust
use streaming_host_sdk::state::{JsonState, StateError, worker::WorkerState};

fn main() -> Result<(), StateError> {
    let state = WorkerState::stdio();
    state.put_json("monitors/desk/profile", &"cinema")?;
    let profile: Option<String> = state.get_json("monitors/desk/profile")?;
    assert_eq!(profile.as_deref(), Some("cinema"));
    Ok(())
}
```

Keys allow up to 256 UTF-8 bytes and values up to 1 MiB. A batch allows 128 checks and changes combined, with up to 2 MiB across their keys and values. Each external identity has a quota of 4,096 records and 16 MiB of stored keys and values. A failed check or quota violation rolls back the whole batch.

The host's application catalog is separate from worker state. Core stores ordered entries in its own SQLite tables, with indexes for cover and Moonlight lookups. A catalog update and its bounded settings checks commit in one transaction. Existing `library/apps-v1` data is read until the first changed catalog write migrates it; the old record remains as a sentinel, and a later legacy write is detected instead of silently overwriting either version. The SDK's worker limits and grants are unchanged.

### Private files

Use `streaming_host_sdk::state::PrivateFiles::data(store)` for durable files and `PrivateFiles::cache(store)` for data you can rebuild. Pass the worker's state handle. These virtual files use relative names and the same per-publisher, per-module database, quota and purge behavior as ordinary state. Reserve the key prefixes `files/data/` and `files/cache/`. The cache persists until removed. `PrivateFiles::temporary()` keeps scratch files in memory until the handle drops.

```rust
use streaming_host_sdk::state::{PrivateFiles, StateResult, StateStore};

fn save(store: &dyn StateStore) -> StateResult<()> {
    let mut data = PrivateFiles::data(store);
    data.write("profiles/default", b"normal")?;
    assert_eq!(data.read("profiles/default")?.unwrap(), b"normal");
    Ok(())
}
```

Embed read-only assets such as templates with `include_bytes!` or `include_str!` when building the executable. They are covered by its package signature. To read or write an existing host file, use a [named file grant](#grant-access-to-named-data-files).

## State for providers and layers

A serving worker uses stdio for its primary interface. Linux and Windows v3 providers and layers get their own ordinary store through `streaming_host_sdk::state::worker::private()?`. Earlier packages need `"access": {"private_state": true}` in the graph and any required state approval. The same private connection serializes settings and any [outbound service calls](plugin-interfaces.md#compose-services-hooks-and-events). Each capability is checked separately. A settings grant or a service grant alone gives no record access. Protected records remain unavailable on this channel. A signed identity keeps the same ordinary records across consumer and provider roles.

Use `JsonState::update_json` for a read-modify-write on one typed record. The callback receives `None` for an absent record. A conflict reloads the previous value and can run the callback again, up to the supplied retry count. Keep the callback free of side effects. Invalid data, an unavailable channel or lost confirmation of the write stops the operation. [Signed connection counter](https://github.com/Nonary/Streaming-SDK/blob/main/host/examples/session_hooks.rs)

## Publish plugin settings

The **Plugins** page shows settings declared by built-in plugins and signed workers. A state worker or interface consumer can call `WorkerState::register_settings(schema)` and read committed values through `WorkerState::settings_reader()`. Interface providers, layers, and capture observers call `streaming_host_sdk::settings::worker::register(schema)` and use `settings::worker::reader()`. The host grants their private settings channel when loading them through the corresponding configured runtime. Use `snapshot().get::<T>(key)` for a field or `snapshot().decode::<T>()` for the whole declaration. [Vue settings authoring](https://github.com/Nonary/Streaming-SDK/blob/main/host/tools/settings-vue/README.md)

To share settings through a plugin's versioned interface, follow [Let plugins edit a setting](plugin-interfaces.md#let-plugins-edit-a-setting). Providers allow peer edits by default. Set `PeerEdits::Deny` to opt out or `PeerEdits::AdminOnly` to require elevation. A field declaration alone gives other plugins no permission to edit it. The administrative console retains its normal access checks.

To share settings through a plugin's versioned interface, follow [Let plugins edit a setting](plugin-interfaces.md#let-plugins-edit-a-setting). Providers allow peer edits by default. Set `PeerEdits::Deny` to opt out or `PeerEdits::AdminOnly` to require elevation. A field declaration alone gives other plugins no permission to edit it. The administrative console retains its normal access checks.

Use `Schema::from_fields` for a simple form in declaration order. The [controller example](session-hooks.md) reads edited values on the next launch or resume. A custom declaration supplies typed fields, bounds, defaults, and a component tree of groups, text, and field bindings. The console renders these through its own Vue components. Use the protected state SDK for credentials. A settings registration and edits survive worker and console restart when their host commands use the same SQLite database. The signed publisher and module ID determine the scope, and `purge` removes that scope's settings along with its ordinary records.

The broker accepts up to 64 signed settings registrations. Republishing a schema preserves saved values for fields temporarily absent from it. The per-record quota bounds the schema and retained values together to at most 1 MiB. A change that exceeds the quota returns a limit error and preserves the committed record.

Each running worker reads current committed values through the schema it published. A worker that reads before publishing pins the persisted declaration on its first successful snapshot. Another version can update the console declaration while the earlier worker continues using its original field names and types. Read settings at the boundary where they take effect. A newly declared field uses its default. A previously saved choice that no longer satisfies the declaration requires an operator replacement. Handle that read error before starting an operation that depends on the field.

## Install a standalone worker on Windows

1. Open **Amaterasu plugins** from Start under the same account that runs the host. Enter the publisher's exact module ID and select **Choose files**.
2. Choose the `.worker`, its `.sig` signature, and the publisher's public `.pem` key. Get the key independently of the download. Never select a private key. Compare the `publisher:` fingerprint and requested operations with what you expected. Cancel if they don't match.
3. **Install** stores the verified standalone worker for this account and registers its permission request. It does not launch anything. Standard workers get their own settings and private state. Review extra requests under **Plugins → Permissions** before choosing **Run once** in the desktop picker.
4. **Remove** deletes the installed files, not grants or saved data. Revoke access separately. Remove the old package before installing a replacement.

This picker is for standalone workers. A worker that provides a session interface, capture, a media pipeline or privileged services requires the corresponding [operator configuration](plugin-interfaces.md). The picker cannot approve permissions or run workers outside the broker.

## Sign and run a native worker

Build the host broker and the example from the host checkout. The example below uses the [standard sandbox](#approve-a-signed-worker) on Linux and Windows. In the commands below, `broker` and `worker` are paths to the resulting executables.

```sh
cargo build --locked -p vibeshine-module-state
cargo build --locked --manifest-path sdk/host/Cargo.toml --features worker --example state_worker
broker=target/debug/vibeshine-module-state
worker=sdk/host/target/debug/examples/state_worker
```

On the publisher machine, use the publisher’s existing Ed25519 key. For a new development identity, create one in a private directory with `openssl genpkey -algorithm ED25519 -out publisher.key`.

```sh
openssl pkey -in publisher.key -pubout -out publisher.pub.pem
"$broker" package-worker "$worker" ./counter.worker
"$broker" signing-input example.counter counter.worker > signing-input.bin
openssl pkeyutl -sign -rawin -inkey publisher.key -in signing-input.bin -out worker.sig
```

On the host, pin the public key independently of the worker package. Run the broker as the host service account. Supply an existing private directory for the database. To share the physical SQLite file with core, pass the same database path as the pairing service.

```sh
"$broker" run pairing.sqlite example.counter publisher.pub.pem worker.sig counter.worker
```

### Package driver requirements

Create a JSON manifest with the version and the drivers the worker uses.

```json
{
  "version": 3,
  "drivers": [
    {"id": "linux.vibeshine-drm", "requirement": "required"}
  ]
}
```

Run `package-worker` to create a separate artifact, then sign that artifact with the existing publisher key and module ID. Give the operator the packaged worker and its signature.

```sh
"$broker" package-worker "$worker" drivers.json example-counter.worker
"$broker" signing-input example.counter example-counter.worker > signing-input.bin
openssl pkeyutl -sign -rawin -inkey publisher.key -in signing-input.bin -out worker.sig
"$broker" run pairing.sqlite example.counter publisher.pub.pem worker.sig example-counter.worker
```

Use the packaged artifact as the executable path in interface and capture observer configurations as well. The host verifies the complete artifact before reading the manifest and starts the original executable bytes in the sandbox. Existing executable-only signatures still work on Linux. The manifest supports up to 32 dependencies and 16 KiB of JSON. The host records requirements before launch, replacing old claims even when the new worker declares no drivers. Missing required drivers appear in the **Plugins** page when the worker and console use the same SQLite database. [Driver IDs, installation hints, and host configuration](linux-vkms.md#declare-a-plugin-dependency)

### Host security and isolation

Amaterasu uses both [optional SDK crates](https://github.com/Nonary/Streaming-SDK/blob/main/host/security/README.md). The host verifies the artifact, maps the configured account, role, graph and devices to a deployment, and stores the operator's decision. The [policy adapter](../sdk/host-plugins/src/permissions.rs) classifies each offered operation. The SDK checks the signed request and selected grants before issuing a live activation.

A reviewed worker's private broker and one-shot channel check the same activation. Service calls must also match the host-bound caller and route before any layer runs. State and settings remain scoped to the worker. A settings grant lets it register its own schema and read its snapshot. Display changes require an approved Admin operation and an assigned target. The host keeps capture ownership and supplies approved frame channels or selected Linux device access separately.

[Caller tracking and delegation](plugin-interfaces.md#delegate-a-specific-operation) apply to nested service requests. The host separately binds each reviewed encoder or capture observer connection to one activation and its exact media operation. Delivery checks the live chain before submission and after acknowledgement. The observer receives metadata only. These media channels supply no general service or command execution capability.

[Deferred operations](plugin-interfaces.md#queue-a-privileged-operation-for-later) require a separate operator rule. The host keeps the queue in memory on the provider's private connection. At execution it checks the original approval generations in the permissions database. Withdrawing and reapproving a plugin cannot revive its outstanding jobs.

Revocation closes the live gates and retires the associated process. The host checks durable approval in the supervisor, outside frame processing. The SDK launcher never retries failed isolation as native execution. Older Linux workers keep their explicit compatibility path.

### Approve a signed worker

The package approval model primarily serves third-party plugins. Amaterasu's trusted, host-linked modules execute natively with the host account's authority, including root or SYSTEM when the service runs under that identity. They use the existing session, device ownership and cleanup rules without going through the signed worker launcher. A package cannot claim built-in status by choosing a module ID, publisher or privilege level.

For a new sandboxed plugin, `package-worker WORKER OUTPUT` packs the v3 manifest `{"version":3,"drivers":[]}`. After signature verification, a new Standard plugin can use its own settings and ordinary state, including [private files](#private-files), without a prompt. The worker stays in Bubblewrap on Linux or AppContainer on Windows. Host resource restrictions, deployment rules, previous decisions and revocation still apply.

For additional access, pass a manifest to `package-worker WORKER MANIFEST.json OUTPUT`. In v3 the [SDK request](https://github.com/Nonary/Streaming-SDK/blob/main/host/src/privileges.rs) defaults to `user` and includes `state` and `settings` as required. List only the extras. A [host file](#grant-access-to-named-data-files) needs a separate approval even for reading. A required operation holds launch until granted. Optional operations start off. Review them in **Plugins → Permissions**.

Use v2 if a worker must run without state or settings. Existing v2 decisions stay in effect. This example permits the launch counter to use its private store and leaves settings optional.

```json
{
  "version": 2,
  "drivers": [],
  "privileges": {
    "level": "user",
    "required": [{"interface":"streaming.worker","major":1,"operation":"state"}],
    "optional": [{"interface":"streaming.worker","major":1,"operation":"settings"}]
  }
}
```

Package and sign the complete artifact. Use the service's private database and the deployment account. On Linux, use a non-root account for standalone execution. Inspection verifies the publisher, ID, signature and bytes without opening state. Review records a request without starting the executable.

```sh
"$broker" package-worker "$worker" permissions.json ./counter-v2.worker
"$broker" signing-input example.counter counter-v2.worker > signing-input.bin
openssl pkeyutl -sign -rawin -inkey publisher.key -in signing-input.bin -out counter-v2.sig
"$broker" inspect-worker example.counter publisher.pub.pem counter-v2.sig counter-v2.worker
"$broker" review-worker pairing.sqlite example.counter publisher.pub.pem counter-v2.sig counter-v2.worker > review.json
```

Open **Plugins → Permissions** as a signed-in operator. Verify the publisher fingerprint, package digest, account, role, resources and requested operations. Select optional operations individually. Approval applies at the next worker launch. Reload a persistent graph at a safe boundary. If a worker supplies the primary protocol, review it before selecting it as the only protocol.

| Requested authority | Operator action |
| --- | --- |
| Standard (`user`) | Approve additional operations in the console or locally. The host must offer each resource or service. |
| Standard · Host permissions (`admin`) | Approve locally on the host. The worker stays in the non-root sandbox and can only use approved broker operations. The console can deny or revoke. |
| Privileged (`root`) | [Approve a fixed native provider or layer](#approve-a-third-party-root-plugin) locally and supply its exact startup pin. This grants the full authority of the privileged host. The console can deny or revoke. |

For a local decision, inspect the review first. This example approves only required operations. The local CLI trusts the account with write access to the private host database. Never feed it a decision file from the publisher.

```sh
"$broker" list-permissions pairing.sqlite
jq '{owner,artifact,scope,revision,action:"approve",optional:[]}' review.json > decision.json
"$broker" decide-permissions pairing.sqlite decision.json > approved.json
"$broker" run pairing.sqlite example.counter publisher.pub.pem counter-v2.sig counter-v2.worker
jq '{owner,artifact,scope,revision,action:"revoke",optional:[]}' approved.json > revoke.json
"$broker" decide-permissions pairing.sqlite revoke.json
```

Use `deny` for a pending review. After denial or revocation, approve from the latest revision to issue a fresh grant. To add an optional grant, check it and choose **Allow selected access**. The local equivalent is `action: "extend"` with just the new entries in `optional` and confirmations for the resulting set. The host retires workers using the replaced approval. The next launch gets the new grants. Revoke and approve again to remove individual grants. Stale decisions are rejected.

Plain and v1 workers retain their configured Linux compatibility path. Windows requires v2 or v3. Once this owner has received a v2 or v3 grant, the host refuses a legacy downgrade.

#### What happens on update

A User or Admin approval covers signed updates under the same publisher key, module ID, platform, account, role and resource scope in this database. Every release gets its own verified package record and activation. The publisher can change what the code does within the approved access.

| Change | Result |
| --- | --- |
| Same or fewer operations | Keep only the operations still requested, offered and approved. Drop unused confirmations. |
| New optional access | Leave it off. The update can run without it. The console flags additional file reads even when the review is collapsed. |
| v2 to v3 | If state or settings was withheld, review the newly required access. |
| Optional becomes required | Continue if it was granted. Otherwise hold the update for review. |
| New required private storage or a local audio, frame, encoder or capture plan | Continue within the same User deployment if the host offers the operation and no previously withheld option or new confirmation is involved. |
| Other extra required access, such as a new network destination, or a move from User to Admin | Keep the installed version selected. Review the new request, locally for Admin. |
| Different publisher, account, resource or connected route | Review a separate deployment. The new worker cannot borrow a grant from another scope. |
| Native Root | Approve the exact package and graph and supply a new startup pin. |

The console identifies new access and preselects previously granted options when reviewing an expansion. The local review can include `previous_grants` for comparison. Supply the full list of optional operations you want to keep in your decision. Withdrawing an approval also revokes every release that shares that decision and invalidates outstanding comparisons in the scope. Separately approved releases have independent decisions.

For sandboxed interface workers, formatting, grant order and disconnected provider entries do not change consent. Provider pins, layer order, service connections, host policies and concrete resource bindings still matter. Existing raw graph approvals migrate on the first exact match. Load the existing configuration before editing it when upgrading an older host. For a fixed package with ambiguous historical decisions, the host asks for review instead of guessing which decision was current.

### Approve a third-party Root plugin

**Root is full machine trust.** Only enable code you would run directly as the service account. Each provider or layer runs in a separate native process. The approved operations limit the plugin's use of the Amaterasu broker. Even an empty list leaves the plugin free to access the operating system with the host's privileges. Built-in modules keep their existing direct path.

Use this route for a fixed, signed v2 interface provider or layer. The [SDK example](https://github.com/Nonary/Streaming-SDK/blob/main/host/examples/native_provider.rs) uses an ordinary PLAY callback for qualification. Sign its entire package, including the [Root manifest](https://github.com/Nonary/Streaming-SDK/blob/main/host/examples/native_provider.manifest.json), as `example.native`. Put the publisher's pinned public key, signature and packaged executable alongside the [graph](https://github.com/Nonary/Streaming-SDK/blob/main/host/examples/native_provider.json) as `plugin.pem`, `plugin.sig` and `worker`. Keep the deployment files and service arguments under operator control.

1. Select `"execution":"root"` on each intended provider or layer. Omitting it selects the sandbox. A Root declaration alone stays inactive. Do not configure an update feed or worker media channels on a native registration. Standalone workers, consumers, capture observers, protected-store commands and dedicated encoder and processor routes do not accept Root.
2. Review the exact deployment on the target platform. Use an already privileged account for approval. Linux requires UID 0. Windows x64 requires an elevated administrator or SYSTEM and binds the review to the deployment account SID. The host never elevates itself. Mixed Linux graphs still require a dedicated non-root `worker_account` for isolated workers.
3. Verify the publisher fingerprint, module, complete artifact hash, account, role, graph and requested operations against your intended installation. Prepare the decision yourself. For the single-provider example, the following commands approve required operations only. Use the actual private host database.

```sh
"$broker" review-interfaces pairing.sqlite native_provider.json > reviews.json
jq . reviews.json
jq -e 'select(length == 1) | .[0] | select(.request.level == "root") |
  {owner,artifact,scope,revision,action:"approve",optional:[]}' reviews.json > choice.json
"$broker" approve-root pairing.sqlite choice.json --accept-full-trust > approved.json
jq -r .launch_pin approved.json
```

4. Put `--trust-root-plugin PIN` immediately after `serve DATABASE` in the trusted service arguments. Repeat the pair for each authorized role. Keep the reviewed graph at the same configuration path, for example in `VIBESHINE_SESSION_HOOKS`. To check a standalone graph use `"$broker" run-interfaces pairing.sqlite native_provider.json --trust-root-plugin PIN`. The check actually executes approved packages. A denied provider can be skipped, so inspect startup logs and the serving process's **Plugins → Permissions** view.

The launch pin identifies a decision. It is safe to display. A publisher, the web console, a configuration file or the database alone cannot supply host startup authorization. A changed package or graph requires a new review and pin. If a pin is lost, revoke and approve again. Remove retired pins from the service arguments. Reapproval issues a fresh pin even for identical code.

Linux supplies the sealed verified ELF image to a fixed Python 3 bootstrap and rechecks approval before execution. Windows stages a locked image under Program Files and checks the suspended child's elevated identity, job and approval before resume. Both use a host-built environment and explicit channels. The SDK exposes `NativeApproval::from_env()` for startup discovery. Native launch failure never changes execution mode.

Revoking through the console or `decide-permissions` closes broker access and retires the supervised child. Revocation cannot roll back machine changes, guarantee that work outside the broker has stopped, or retract settings already applied to an active PLAY. Remove the old startup pin and inspect resources owned by the plugin before reuse.

### Granted resources and revocation

`streaming.worker` major 1 is reserved for host channels. A manifest cannot create a resource the deployment did not configure.

| Operation | Additional condition |
| --- | --- |
| `state` | Private state for the signed identity. Providers and layers using v2 also need `access.private_state`. |
| `settings` | Register and read this worker's own settings. Use v2 for settings-only access. |
| `file.read.<name>` | Read one [named data file](#grant-access-to-named-data-files) through the host. |
| `file.write.<name>` | Replace the contents of one named data file. Read access requires its own grant. |
| `gpu` | Use the [selected Linux render node](plugin-interfaces.md#send-stream-packets-and-use-a-hardware-encoder) or the [reviewed Windows adapter](../sdk/host-plugins/assigned.md#windows-desktop-capture-with-d3d11). No frame delivery or capture authority. |
| `protected` | Must be required on an Admin package. Use `review-protected` and `run-protected` with the separately provisioned protected store. |
| `network.udp.<name>`, `network.tcp.<name>` | Send to and receive from one [named Linux or Windows destination](plugin-interfaces.md#approve-individual-destinations) per operation. |
| `network` | Compatibility option for a configured list of Linux UDP and TCP peers. |
| `frame_plan` | Only a User provider or layer assigned to the [frame plan hook](session-hooks.md#offer-a-cosmetic-frame-plan). No raw images. |
| `audio_plan`, `input_plan`, `gamepad_plan`, `launch_plan` | Independent User grants for the corresponding [session hooks](session-hooks.md#configure-user-processing). The provider and each participating layer need the matching grant. No raw data, device access or process creation. |
| `pcm_observe`, `pcm_filter` | Separate [scoped User grants](session-hooks.md#review-audio-and-controller-access) to read the desktop mix or replace packets before the host applies channel limits. Audio may include other apps. |
| `gamepad_observe`, `haptics_observe`, `gamepad_filter` | Separate User grants for normalized input, post-limit feedback and [button suppression](session-hooks.md#review-audio-and-controller-access) on selected slots. |
| `capture`, `capture.admin`, `capture.read`, `capture.read.admin` | [Operator-assigned source or pixel observer](../sdk/host-plugins/assigned.md). Admin variants require local Admin approval. A worker cannot select a desktop. |
| `library`, `launch.resolve` | [Assigned library or launch resolver](../sdk/host-plugins/assigned.md). The host retains the commands and validates the selected key. |
| `process` | Signed User [CPU processing](../sdk/host-plugins/cpu-processor.md) or an assigned picture processor. The Linux GPU path requires a separate source, shape, account and render node review. |
| `encoder` | Required for signed video. [Linux and Windows x64 playback](plugin-interfaces.md#run-a-signed-encoder) needs its own User review for the configured encoder and resources. |
| `observe` | The legacy Virtual Screen observer requires this operation. It receives capture metadata only. |
| `encoder_plan`, `capture_observe`, `encoder_observe` | Independent [session policy and report](session-hooks.md#offer-encoder-hints-and-observe-capture) grants without pixel or coded media access. |
| `portable.prepare`, `portable.event`, `portable.invoke` | [Signed portable libraries](../sdk/host/portable/session/isolated-session.md) declare the matching callbacks in their policy. Peer methods also require caller approval. |
| `media.raw_video`, `media.coded_video`, `media.opus` | Separate approved [portable observation](../sdk/host/portable/session/isolated-media.md) channels for a selected PLAY. |

For [interface sessions](plugin-interfaces.md#run-a-general-interface-session), name each outbound service by interface, major version and operation. Review the whole configuration with `"$broker" review-interfaces pairing.sqlite session.json`. This command returns an array. Choose the exact record before preparing a decision. A configured playback encoder registers on host startup. Review it beforehand with `"$broker" review-encoder pairing.sqlite encoder.json`. An observer registers on the first attempted open.

Revocation closes the local in-memory gate as part of the decision. A worker in another process checks its original activation every 100 ms. A missing or changed approval, or a database read error other than a lock, closes the gate. During lock contention the reader retries for about half a second. Named file operations and new brokered connections wait for a verified result. Established network sends and receives check their live grants in memory. A persistent lock retires the activation and produces a warning. Check storage health before restarting the worker.

The host enables SQLite write-ahead logging on the ordinary state database when supervising an approved worker, after legacy identity migration. Use a private local filesystem. For a live backup, use SQLite's backup facility so the backup includes committed data in the write-ahead log. Leave the `-wal` and `-shm` files under SQLite's control. If the journal cannot switch modes, the bounded lock retries still apply.

The worker owner stops the exact child and closes broker channels. A process-exit claim stays reserved until the reaper confirms exit. The displayed decision describes authorization. It does not certify completed cleanup or undo work already performed. Reapproval cannot revive an older handle.

Operators can use authenticated `GET /api/plugins/permissions` and `PUT /api/plugins/permissions` with the existing console session and CSRF protection. Bearer tokens cannot administer permissions. Use `EffectiveGrants::from_env()` from the worker SDK for startup discovery. The host checks actual access independently.

### Approve permission combinations

Review the permissions a worker would hold together in **Plugins → Permissions**. Amaterasu asks for separate confirmation when the selected operations include outbound networking and any of the following capabilities. This applies to named destinations and the older `network` operation on reviewed v2 workers.

| Confirmation ID | Other capability |
| --- | --- |
| `network-file-read` | Reading any named file |
| `network-encoder` | Encoder access |
| `network-process` | Dedicated frame processing |
| `network-protected` | Protected storage |

A rule is relevant only when the deployment can supply both capabilities. For instance, the standalone protected worker has no network channel. An audio plan receives metadata and proposes gain settings. It receives no audio samples.

For local approval, add `"confirm_combinations":["network-file-read"]` to the decision if you intend to grant both file reading and network delivery. Match exactly the IDs of the applicable `confirm` rules in the review's `combinations`. The saved review lists `confirmed_combinations`. An update can retain a confirmation only when the same approved combination remains effective in the same scope. Revocation, a changed rule or a newly effective pair requires another decision. When an older v2 approval first comes up for review, launch or update, a previously granted sensitive pair returns to pending. Single-sided selections remain usable.

An operator can add `permission_combinations` to the interface graph or the signed encoder configuration. This example prohibits sending to the telemetry endpoint from a worker that can read the profile.

```json
{
  "permission_combinations": [{
    "id": "keep-profile-local",
    "action": "deny",
    "left": [{"interface":"streaming.worker","major":1,"operation":"file.read.profile"}],
    "right": [{"interface":"streaming.worker","major":1,"operation":"network.tcp.telemetry"}]
  }]
}
```

Each rule matches a selected operation on each side. Use exact interface, major and operation triples, including service calls. A `deny` wins over all confirmations. If both sides are required the deployment is unsupported. Use `confirm` to ask the operator to decide. Supply at most 32 rules with distinct SDK names and at most 128 distinct operations per rule. The four built-in IDs are reserved. A graph with these rules requires v2 packages.

The policy applies to one worker activation. It does not track data passed between separate processes or constrain direct OS access by trusted native code. For session plans, also [limit the provider and its layers to specific clients, seats, applications and local slots](session-hooks.md#limit-a-provider-or-layer-to-selected-sessions).

### Grant access to named data files

Sandboxed workers start without host data files. A v3 plugin can use its private cache without additional access. For file exchange, use an operator-owned [interface session](plugin-interfaces.md#run-a-general-interface-session). Add a top-level `files` list next to `providers` and `consumers`.

```json
{
  "files": [
    {"name":"input","path":"/srv/amaterasu/data/source.json","access":"read"},
    {"name":"output","path":"/srv/amaterasu/data/result.json","access":"write"}
  ]
}
```

The plugin signs a v3 manifest with a read request for `input` and an optional write request for `output`. The operator can see the name, path and direction in the review.

```json
{
  "version":3, "drivers":[],
  "privileges":{
    "level":"user",
    "required":[{"interface":"streaming.worker","major":1,"operation":"file.read.input"}],
    "optional":[{"interface":"streaming.worker","major":1,"operation":"file.write.output"}]
  }
}
```

Review the graph and approve the optional write only if the plugin should produce output. Use `read_write` in the host mapping to offer both operations on a single file. Select each permission separately. The [SDK client](https://github.com/Nonary/Streaming-SDK/blob/main/host/README.md) calls `state::worker::private()?.read_file("input")` or `write_file("output", bytes)`. It receives no directory access or host paths. File grants on a provider or layer require the scoped handshake. The original caller and each intermediary must also hold the matching permission. A worker-created thread without a live context cannot use that provider's file access.

Use up to 32 pre-existing regular files, at most 1 MiB each, in an operator-controlled directory. Use absolute paths without symlinks or multiple hard links. Reserve each output for untrusted data. Never map service configuration, executable inputs, protected data or the permissions database as writable. File writes update the pinned file in place. They can be partial on I/O failure. Replacing the underlying file changes the reviewed scope when the graph is reopened. See the [signed graph test](../sdk/host-runtime/crates/module-state/tests/linux/files.rs).

## Isolation boundary

The restrictions below apply to sandboxed workers. [Third-party Root plugins](#approve-a-third-party-root-plugin) use a separate full-trust launch path.

On Linux, the broker launches the verified executable in a Bubblewrap mount, PID, network, user and IPC namespace. It supplies the exact verified bytes through a sealed memory file, closes unrelated inherited descriptors, clears the environment, drops capabilities and makes the worker root read-only. The root contains the worker and individual system runtime libraries. The broker owns the database and assigns the namespace before it reads the first IPC request. Every state operation, including preconditions, runs against that identity. The trusted host process and the OS remain part of the security boundary. [Linux launcher](https://github.com/Nonary/Streaming-SDK/blob/main/host/sandbox/src/linux.rs) · [Bubblewrap security model](https://github.com/containers/bubblewrap#sandbox-security)

The Linux launcher requires user namespaces, Bubblewrap with `--disable-userns`, `--ro-bind-data` and `--seccomp`, Python 3 with ctypes and libseccomp.so.2. The process filter blocks child processes and allows worker threads. Named file grants also need `openat2` and the host's `/proc/self/fd`. Run the standalone state and protected-state worker commands as a non-root service account. The interface launcher also supports a root service that selects an explicit non-root worker account. Signed providers and consumers can receive per-package outbound networking and encoder access. [Worker media configuration](plugin-interfaces.md#send-stream-packets-and-use-a-hardware-encoder)

On Windows x64, use a signed v2 or v3 executable and omit `worker_account`. Review and launch under the same Windows account. The scope includes its SID. The [launcher](https://github.com/Nonary/Streaming-SDK/blob/main/host/sandbox/windows/src/lib.rs) stages the verified image for a fresh AppContainer and passes only selected pipes and a host-built environment. Before resuming the process it verifies the account, container SID, low integrity, zero capabilities, lack of elevation, a single-process job and current approval. Use a headless executable with dependencies available in that environment. Desktop DLLs can fail to load in a service session.

Windows supports ordinary state, settings, service calls, [named outbound UDP and TCP destinations](plugin-interfaces.md#approve-individual-destinations), [session hooks](session-hooks.md) and [assigned display operations](plugin-interfaces.md#lease-an-assigned-display). The broker keeps the connected sockets and exchanges data only with approved peers. Direct network access remains disabled in AppContainer. For signed CPU encoders, desktop observers, GPU selection and library workers, see the [assignment guide](../sdk/host-plugins/assigned.md). Run the capture host in the approved interactive Windows session. The host passes copied pixels to AppContainer. Standalone protected worker storage remains Linux-only. Built-in pairing has separate protected storage on both platforms. Sandbox failure keeps that worker unavailable. There is no automatic retry as trusted code.

In **Plugins → Permissions**, the backend identifies the launch boundary. The active count covers confirmed workers for the current approval in the serving process. A valid first request or provider handshake confirms an instance. A fresh CLI process sees no live instances from another host. Revocation or observed exit retires the instance. Hardware cleanup may still be finishing.

The CLI emits UTF-8. In Windows PowerShell set `[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)` before parsing native output. Write decision JSON as UTF-8 without a BOM and preserve the exact scope string.

## Protected records

Use the SDK's `ProtectedStateStore` for credentials. It exposes a read and an atomic compare-and-exchange. The host grants it independently of ordinary state and binds it to the verified publisher and module ID. Using the same record key in both stores addresses two separate records. A worker launched with the ordinary `run` command receives `StateError::Unavailable` on protected operations.

```rust
use streaming_host_sdk::state::{ProtectedStateStore, StateError, worker::WorkerState};

fn save_first_token(token: &[u8]) -> Result<(), StateError> {
    WorkerState::stdio().compare_exchange_secret("service/token", None, Some(token))
}
```

Passing the previous bytes as the expected value supports rotation. Passing `None` as the replacement deletes the record. A mismatched expected value returns `StateError::Conflict`. The host's ordinary `purge` command removes ordinary records. Protected records have a separate lifetime.

### Linux provisioning

Install the built `vibeshine-module-state` executable in an administrator-controlled location. Start its `protect-core` command as root with the numeric UID that runs pairing. Keep the broker running. For example, with a dedicated service account named `vibeshine`:

```sh
sudo /usr/local/sbin/vibeshine-module-state protect-core "$(id -u vibeshine)"
```

For a native worker, run a separate broker for each protected grant. The root-side public key is the operator's approved pin. Run the second command as the dedicated service account.

```sh
sudo /usr/local/sbin/vibeshine-module-state protect-module "$(id -u vibeshine)" example.counter /etc/vibeshine/publisher.pub.pem
vibeshine-module-state run-protected pairing.sqlite example.counter /etc/vibeshine/publisher.pub.pem worker.sig ./worker
```

The brokers keep `/var/lib/vibeshine-protected/protected.sqlite` root-owned at mode `0600` in a root-owned `0700` directory. Each broker grants one namespace over its Unix socket. The kernel supplies both endpoints' UIDs. The client checks for a root broker and the broker checks the service UID. Other processes running as the granted service UID share its authority, so use a dedicated service account. The isolated worker receives only SDK RPC on its private pipes.

### Windows provisioning

Run pairing as LocalSystem or an elevated administrator. The host creates `Vibeshine.ProtectedState` under the system ProgramData folder with a protected, inheritable DACL. SYSTEM and built-in Administrators have data access. An owner-rights entry limits the implicit privileges of the account that creates each journal. Startup checks the directory and existing files before opening SQLite and fails if an ACL grants broader access. [Windows owner rights](https://learn.microsoft.com/en-us/windows-server/identity/ad-ds/manage/understand-security-identifiers)

### macOS provisioning

Launch the desktop host from the signed-in user's unlocked Mac desktop. A separate SSH session may lack access to that user's Keychain. The SDK uses the user's default local [macOS Keychain](https://developer.apple.com/documentation/technotes/tn3137-on-mac-keychains) for the host identity and, once configured, the web console account. Keychain access controls apply to the host application. Use the same account, Keychain and application signing identity after upgrades. If macOS requests access, verify the requesting application before granting it.

The SDK serializes credential changes across processes with an empty private file at `~/Library/Application Support/org.streaming-sdk.host.protected.lock`. The file contains no credentials. This macOS backend serves the built-in host only.

For controller input, place the signed [MacUSBIP app](https://github.com/tarekwasfy01/MacUSBIP/releases) at `/Applications/USBIP Client.app` or bundle it in the host app at `Contents/Helpers/USBIP Client.app`. Enable the host controller setting and grant controller access to the paired client. The [SDK provider](../sdk/modules/usbip/README.md) attaches a [virtual controller](macos.md#controller-setup) per active slot over localhost. The desktop package includes the receiver and its notices. Existing Moonlight clients can send normal controller packets. Connections release their controllers on disconnect. For [device forwarding and waveform haptics](usbip.md), opt in separately. Without the signed receiver, the host omits controller support and keeps the other granted inputs available.

## Pairing database upgrades

Stop the old pairing process before upgrading. Core keeps paired client certificates in its ordinary private SDK namespace under `devices/<sha256-of-certificate>`. The host ID, TLS certificate and private key form one protected record. Only its locator and public fingerprint are kept alongside the device records.

On first startup, core validates the legacy key and its certificate, writes the protected record, reads it back, then retires the legacy table in a transaction. A retry after interruption reuses the same locator and identity. A missing committed identity, a mismatched certificate, or an unavailable protected store fails startup. Existing Moonlight clients keep their certificate pin. Back up the ordinary pairing database and the corresponding protected store together. On macOS, use a system backup that preserves the user's Keychain. Protect any pre-upgrade backups that still contain the old key. [Core migration](../sdk/host-runtime/crates/core/src/identity.rs)


## Select scoped desktop filters and paired targets

On Linux and Windows x64 the host can load [signed CPU filters](../sdk/host-plugins/cpu-processor.md#select-a-desktop-filter-at-play) from `STREAMING_CPU_PROCESSORS` and [signed launch resolvers](../sdk/host-plugins/assigned.md#advertise-a-paired-launch-target) from `STREAMING_LAUNCH_TARGETS`. Use operator-controlled JSON files separated by the system path separator. Leave both unset for normal startup.

Only the selected client, channel, app and approved layout qualify for CPU processing. Most Linux captures use DMA-BUF. The filter leaves that format unchanged and reports the mismatch. The broker accepts a launch target only after a separate User approval for the exact contract. Review the proposed scope with `vibeshine-module-state review-assigned DATABASE CONFIG.json`, record the local decision and restart to use a newly approved package. Removing that grant withdraws the offer and blocks a selected launch or resume. A target grants no control over desktops, devices or applications.
