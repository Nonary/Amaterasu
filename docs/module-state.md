# Private state for native modules

The host binds each external state grant to the worker’s approved Ed25519 public key and module ID. The publisher signs a domain-separated message containing the worker ABI version, module ID, and SHA-256 digest of the worker artifact. This digest covers the executable and any appended driver manifest. The operator supplies the pinned public key from trusted configuration. The private signing key stays with the publisher.

A new signed release under the same key and ID sees the same records. Two modules from one publisher have separate records. Another publisher using the same module ID also starts with an empty store. Key rotation creates a new identity and requires an explicit data migration to inherit an old store. The operator can stop a worker and use the host's `purge` command to remove its records. Exiting, disabling, or replacing the executable retains them.

## Write a worker

Enable the SDK’s `worker` feature. A native executable obtains its handle with `WorkerState::stdio()`. Reserve stdin and stdout for the state channel. The SDK supplies byte operations, optional typed JSON helpers, literal prefix listing, and an atomic batch with value preconditions. A successful write has committed to SQLite. Retry a read-modify-write when its precondition returns `StateError::Conflict`. Use a schema version in your own data for migrations. [Runnable worker example](https://github.com/Nonary/Streaming-SDK/blob/alpha-development/host/examples/state_worker.rs)

```rust
use vibeshine_sdk::state::{JsonState, StateError, worker::WorkerState};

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

## State for providers and layers

A serving worker uses stdio for its primary interface. On a configured Linux or Windows provider or layer, `"access": {"private_state": true}` grants its own ordinary store through `vibeshine_sdk::state::worker::private()?`. The same private connection serializes settings and any [outbound service calls](plugin-interfaces.md#compose-services-hooks-and-events). Each capability is checked separately. A settings grant or a service grant alone gives no record access. Protected records remain unavailable on this channel. A signed identity keeps the same ordinary records across consumer and provider roles.

Use `JsonState::update_json` for a read-modify-write on one typed record. The callback receives `None` for an absent record. A conflict reloads the previous value and can run the callback again, up to the supplied retry count. Keep the callback free of side effects. Invalid data, an unavailable channel or lost confirmation of the write stops the operation. [Signed connection counter](https://github.com/Nonary/Streaming-SDK/blob/alpha-development/host/examples/session_hooks.rs)

## Publish plugin settings

The **Plugins** page shows settings declared by built-in plugins and signed workers. A state worker or interface consumer can call `WorkerState::register_settings(schema)` and read committed values through `WorkerState::settings_reader()`. Interface providers, layers, and capture observers call `vibeshine_sdk::settings::worker::register(schema)` and use `settings::worker::reader()`. The host grants their private settings channel when loading them through the corresponding configured runtime. Use `snapshot().get::<T>(key)` for a field or `snapshot().decode::<T>()` for the whole declaration. [Vue settings authoring](https://github.com/Nonary/Streaming-SDK/blob/alpha-development/host/tools/settings-vue/README.md)

Use `Schema::from_fields` for a simple form in declaration order. The [controller example](session-hooks.md) reads edited values on the next launch or resume. A custom declaration supplies typed fields, bounds, defaults, and a component tree of groups, text, and field bindings. The console renders these through its own Vue components. Use the protected state SDK for credentials. A settings registration and edits survive worker and console restart when their host commands use the same SQLite database. The signed publisher and module ID determine the scope, and `purge` removes that scope's settings along with its ordinary records.

The broker accepts up to 64 signed settings registrations. Republishing a schema preserves saved values for fields temporarily absent from it. The per-record quota bounds the schema and retained values together to at most 1 MiB. A change that exceeds the quota returns a limit error and preserves the committed record.

Each running worker reads current committed values through the schema it published. A worker that reads before publishing pins the persisted declaration on its first successful snapshot. Another version can update the console declaration while the earlier worker continues using its original field names and types. Read settings at the boundary where they take effect. A newly declared field uses its default. A previously saved choice that no longer satisfies the declaration requires an operator replacement. Handle that read error before starting an operation that depends on the field.

## Sign and run a native worker

Build the host broker and the example from the host checkout. The executable-only example below is for Linux. For Windows, use the [v2 packaging and approval flow](#approve-a-signed-worker). In the commands below, `broker` and `worker` are paths to the resulting executables.

```sh
cargo build --locked -p vibeshine-module-state
cargo build --locked --manifest-path sdk/host/Cargo.toml --features worker --example state_worker
broker=target/debug/vibeshine-module-state
worker=sdk/host/target/debug/examples/state_worker
```

On the publisher machine, use the publisher’s existing Ed25519 key. For a new development identity, create one in a private directory with `openssl genpkey -algorithm ED25519 -out publisher.key`.

```sh
openssl pkey -in publisher.key -pubout -out publisher.pub.pem
"$broker" signing-input example.counter "$worker" > signing-input.bin
openssl pkeyutl -sign -rawin -inkey publisher.key -in signing-input.bin -out worker.sig
```

On the host, pin the public key independently of the worker package. Run the broker as the host service account. Supply an existing private directory for the database. To share the physical SQLite file with core, pass the same database path as the pairing service.

```sh
"$broker" run pairing.sqlite example.counter publisher.pub.pem worker.sig "$worker"
```

### Package driver requirements

Create a JSON manifest with the version and the drivers the worker uses.

```json
{
  "version": 1,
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

### Approve a signed worker

The package approval model primarily serves third-party plugins. Amaterasu's trusted, host-linked modules execute natively with the host account's authority, including root or SYSTEM when the service runs under that identity. They use the existing session, device ownership and cleanup rules without going through the signed worker launcher. A package cannot claim built-in status by choosing a module ID, publisher or privilege level.

Use a v2 manifest for Windows and for reviewed Linux packages. The [SDK request](https://github.com/Nonary/Streaming-SDK/blob/alpha-development/host/src/privileges.rs) declares the minimum operations for launch plus any optional features. The level defaults to `user`. This example permits the launch counter to use its existing private store. Settings remain optional.

```json
{
  "version": 2,
  "drivers": [],
  "privileges": {
    "level": "user",
    "required": [{"interface":"vibeshine.worker","major":1,"operation":"state"}],
    "optional": [{"interface":"vibeshine.worker","major":1,"operation":"settings"}]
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
| User | Approve in the console or locally. Every requested operation also needs a matching host resource or service grant. |
| Admin | Approve locally on the host. The worker stays in the non-root sandbox and can only use approved broker operations. The console can deny or revoke. |
| Root | [Approve a fixed native provider or layer](#approve-a-third-party-root-plugin) locally and supply its exact startup pin. This grants the full authority of the privileged host. The console can deny or revoke. |

For a local decision, inspect the review first. This example approves only required operations. The local CLI trusts the account with write access to the private host database. Never feed it a decision file from the publisher.

```sh
"$broker" list-permissions pairing.sqlite
jq '{owner,artifact,scope,revision,action:"approve",optional:[]}' review.json > decision.json
"$broker" decide-permissions pairing.sqlite decision.json > approved.json
"$broker" run pairing.sqlite example.counter publisher.pub.pem counter-v2.sig counter-v2.worker
jq '{owner,artifact,scope,revision,action:"revoke",optional:[]}' approved.json > revoke.json
"$broker" decide-permissions pairing.sqlite revoke.json
```

Use `deny` for a pending review. After denial or revocation, approve from the latest revision to issue a fresh grant. Revoke first to change the optional set of an approved worker. A stale decision is rejected. A review is specific to one private database, publisher, module, artifact, platform, role, account and configured resource set. A changed signed package requires review again. On Linux, plain and v1 workers keep their configured grants. Windows requires a reviewed v2 package. Once an owner has received v2 approval in this deployment, the host refuses a legacy downgrade for that owner.

### Approve a third-party Root plugin

**Root is full machine trust.** Only enable code you would run directly as the service account. Each provider or layer runs in a separate native process. The approved operations limit the plugin's use of the Amaterasu broker. Even an empty list leaves the plugin free to access the operating system with the host's privileges. Built-in modules keep their existing direct path.

Use this route for a fixed, signed v2 interface provider or layer. The [SDK example](https://github.com/Nonary/Streaming-SDK/blob/alpha-development/host/examples/native_provider.rs) uses an ordinary PLAY callback for qualification. Sign its entire package, including the [Root manifest](https://github.com/Nonary/Streaming-SDK/blob/alpha-development/host/examples/native_provider.manifest.json), as `example.native`. Put the publisher's pinned public key, signature and packaged executable alongside the [graph](https://github.com/Nonary/Streaming-SDK/blob/alpha-development/host/examples/native_provider.json) as `plugin.pem`, `plugin.sig` and `worker`. Keep the deployment files and service arguments under operator control.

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

`vibeshine.worker` major 1 is reserved for host channels. A manifest cannot create a resource the deployment did not configure.

| Operation | Additional condition |
| --- | --- |
| `state` | Private state for the signed identity. Providers and layers also need `access.private_state`. |
| `settings` | Host settings registration for this worker. |
| `protected` | Must be required on an Admin package. Use `review-protected` and `run-protected` with the separately provisioned protected store. |
| `network` | Only the UDP and TCP peers in this deployment. |
| `frame_plan` | Only a User provider or layer assigned to the [frame plan hook](session-hooks.md#offer-a-cosmetic-frame-plan). No raw images. |
| `audio_plan`, `input_plan`, `gamepad_plan`, `launch_plan` | Independent User grants for the corresponding [session hooks](session-hooks.md#configure-user-processing). The provider and each participating layer need the matching grant. No raw data, device access or process creation. |
| `process` | Required for a User GPU processor. Separate Linux qualification role scoped to source, shape, account and Intel render node. |
| `encoder` | Required for signed video. [Linux playback](plugin-interfaces.md#run-a-signed-linux-encoder) needs its own User v2 review for the configured encoder and resources. |
| `observe` | A capture observer must require this operation. It receives capture metadata only. |

For [interface sessions](plugin-interfaces.md#run-a-general-interface-session), name each outbound service by interface, major version and operation. Review the whole configuration with `"$broker" review-interfaces pairing.sqlite session.json`. This command returns an array. Choose the exact record before preparing a decision. A configured playback encoder registers on host startup. Review it beforehand with `"$broker" review-encoder pairing.sqlite encoder.json`. An observer registers on the first attempted open.

Revocation closes the local in-memory gate as part of the decision. A worker in another process observes the durable revision through a background check every 100 ms with an 80 ms SQLite busy timeout. A failed check retires that activation. The worker owner stops the exact child and closes broker channels. A process-exit claim stays reserved until the reaper confirms exit. The displayed decision describes authorization. It does not certify completed cleanup or undo work already performed. Reapproval cannot revive an older handle.

Operators can use authenticated `GET /api/plugins/permissions` and `PUT /api/plugins/permissions` with the existing console session and CSRF protection. Bearer tokens cannot administer permissions. Use `EffectiveGrants::from_env()` from the worker SDK for startup discovery. The host checks actual access independently.

## Isolation boundary

The restrictions below apply to sandboxed workers. [Third-party Root plugins](#approve-a-third-party-root-plugin) use a separate full-trust launch path.

On Linux, the broker launches the verified executable in a Bubblewrap mount, PID, network, user and IPC namespace. It supplies the exact verified bytes through a sealed memory file, closes unrelated inherited descriptors, clears the environment, drops capabilities and makes the worker root read-only. The root contains the worker and individual system runtime libraries. The broker owns the database and assigns the namespace before it reads the first IPC request. Every state operation, including preconditions, runs against that identity. The trusted host process and the OS remain part of the security boundary. [Linux launcher](../crates/module-state/src/module/linux.rs) · [Bubblewrap security model](https://github.com/containers/bubblewrap#sandbox-security)

The Linux launcher requires user namespaces, Bubblewrap with `--disable-userns` and `--ro-bind-data`, and Python 3 for descriptor setup. Run the standalone state and protected-state worker commands as a non-root service account. The interface launcher also supports a root service that selects an explicit non-root worker account. Signed providers and consumers can receive per-package outbound networking and encoder access. [Worker media configuration](plugin-interfaces.md#send-stream-packets-and-use-a-hardware-encoder) On Windows x64, use a signed v2 executable and omit `worker_account`. Review and launch under the same Windows account. The scope includes its SID. The [launcher](../crates/worker-windows/src/lib.rs) stages the verified image for a fresh AppContainer and passes only selected pipes and a host-built environment. Before resuming the process it verifies the account, container SID, low integrity, zero capabilities, lack of elevation, a single-process job and current approval. Use a headless executable with dependencies available in that environment. Desktop DLLs can fail to load in a service session.

Windows supports ordinary state, settings, service calls, [session hooks](session-hooks.md) and [assigned display operations](plugin-interfaces.md#lease-an-assigned-display). Worker network, encoder, capture observer and protected-store channels remain Linux-only. Built-in pairing has separate protected storage on both platforms. Sandbox failure keeps that worker unavailable. There is no automatic retry as trusted code.

In **Plugins → Permissions**, the backend identifies the launch boundary. The active count covers confirmed workers for the current approval in the serving process. A valid first request or provider handshake confirms an instance. A fresh CLI process sees no live instances from another host. Revocation or observed exit retires the instance. Hardware cleanup may still be finishing.

The CLI emits UTF-8. In Windows PowerShell set `[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)` before parsing native output. Write decision JSON as UTF-8 without a BOM and preserve the exact scope string.

## Protected records

Use the SDK's `ProtectedStateStore` for credentials. It exposes a read and an atomic compare-and-exchange. The host grants it independently of ordinary state and binds it to the verified publisher and module ID. Using the same record key in both stores addresses two separate records. A worker launched with the ordinary `run` command receives `StateError::Unavailable` on protected operations.

```rust
use vibeshine_sdk::state::{ProtectedStateStore, StateError, worker::WorkerState};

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

## Pairing database upgrades

Stop the old pairing process before upgrading. Core keeps paired client certificates in its ordinary private SDK namespace under `devices/<sha256-of-certificate>`. The host ID, TLS certificate and private key form one protected record. Only its locator and public fingerprint are kept alongside the device records.

On first startup, core validates the legacy key and its certificate, writes the protected record, reads it back, then retires the legacy table in a transaction. A retry after interruption reuses the same locator and identity. A missing committed identity, a mismatched certificate, or an unavailable protected store fails startup. Existing Moonlight clients keep their certificate pin. Back up the ordinary pairing database and the protected database together with appropriate permissions. Protect any pre-upgrade backups that still contain the old key. [Core migration](../crates/vibeshine-core/src/identity.rs)
