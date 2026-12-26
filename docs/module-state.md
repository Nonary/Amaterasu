# Private state for native modules

The [SDK host manager](../sdk/host-plugins/README.md) owns per-plugin state, signed worker admission, settings and updates. The `vibeshine-module-state` crate re-exports the SDK API for existing embedders. Amaterasu supplies its operator commands, saved log policy and protected service configuration. The default SDK build for independent hosts leaves that protected service disabled.

The host binds each external state grant to the worker’s approved Ed25519 public key and module ID. The publisher signs a domain-separated message containing the worker ABI version, module ID, and SHA-256 digest of the worker artifact. This digest covers the executable and any appended driver manifest. The operator supplies the pinned public key from trusted configuration. The private signing key stays with the publisher.

A new signed release under the same key and ID sees the same records. Two modules from one publisher have separate records. Another publisher using the same module ID also starts with an empty store. Key rotation creates a new identity and requires an explicit data migration to inherit an old store. The operator can stop a worker and use the host's `purge` command to remove its records. Exiting, disabling, or replacing the executable retains them.

## Write a worker

Enable the SDK’s `worker` feature. A native executable obtains its handle with `WorkerState::stdio()`. Reserve stdin and stdout for the state channel. The SDK supplies byte operations, optional typed JSON helpers, literal prefix listing, and an atomic batch with value preconditions. A successful write has committed to SQLite. Retry a read-modify-write when its precondition returns `StateError::Conflict`. Use a schema version in your own data for migrations. [Runnable worker example](https://github.com/Nonary/Streaming-SDK/blob/main/host/examples/state_worker.rs)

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

A serving worker uses stdio for its primary interface. On a configured Linux provider or layer, `"access": {"private_state": true}` grants its own ordinary store through `vibeshine_sdk::state::worker::private()?`. The same private connection serializes settings and any [outbound service calls](plugin-interfaces.md#compose-services-hooks-and-events). Each capability is checked separately. A settings grant or a service grant alone gives no record access. Protected records remain unavailable on this channel. A signed identity keeps the same ordinary records across consumer and provider roles.

Use `JsonState::update_json` for a read-modify-write on one typed record. The callback receives `None` for an absent record. A conflict reloads the previous value and can run the callback again, up to the supplied retry count. Keep the callback free of side effects. Invalid data, an unavailable channel or lost confirmation of the write stops the operation. [Signed connection counter](https://github.com/Nonary/Streaming-SDK/blob/main/host/examples/session_hooks.rs)

## Publish plugin settings

The **Plugins** page shows settings declared by built-in plugins and signed workers. A state worker or interface consumer can call `WorkerState::register_settings(schema)` and read committed values through `WorkerState::settings_reader()`. Interface providers, layers, and capture observers call `vibeshine_sdk::settings::worker::register(schema)` and use `settings::worker::reader()`. The host grants their private settings channel when loading them through the corresponding configured runtime. Use `snapshot().get::<T>(key)` for a field or `snapshot().decode::<T>()` for the whole declaration. [Vue settings authoring](https://github.com/Nonary/Streaming-SDK/blob/main/host/tools/settings-vue/README.md)

Use `Schema::from_fields` for a simple form in declaration order. The [controller example](session-hooks.md) reads edited values on the next launch or resume. A custom declaration supplies typed fields, bounds, defaults, and a component tree of groups, text, and field bindings. The console renders these through its own Vue components. Use the protected state SDK for credentials. A settings registration and edits survive worker and console restart when their host commands use the same SQLite database. The signed publisher and module ID determine the scope, and `purge` removes that scope's settings along with its ordinary records.

The broker accepts up to 64 signed settings registrations. Republishing a schema preserves saved values for fields temporarily absent from it. The per-record quota bounds the schema and retained values together to at most 1 MiB. A change that exceeds the quota returns a limit error and preserves the committed record.

Each running worker reads current committed values through the schema it published. A worker that reads before publishing pins the persisted declaration on its first successful snapshot. Another version can update the console declaration while the earlier worker continues using its original field names and types. Read settings at the boundary where they take effect. A newly declared field uses its default. A previously saved choice that no longer satisfies the declaration requires an operator replacement. Handle that read error before starting an operation that depends on the field.

## Sign and run a native worker

Build the host broker and the example from the host checkout. In the commands below, `broker` and `worker` are paths to the resulting executables.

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

Use the packaged artifact as the executable path in interface and capture observer configurations as well. The host verifies the complete artifact before reading the manifest and starts the original executable bytes in the sandbox. Existing executable-only signatures still work. The manifest supports up to 32 dependencies and 16 KiB of JSON. The host records requirements before launch, replacing old claims even when the new worker declares no drivers. Missing required drivers appear in the **Plugins** page when the worker and console use the same SQLite database. [Driver IDs, installation hints, and host configuration](linux-vkms.md#declare-a-plugin-dependency)

## Isolation boundary

On Linux, the broker launches the verified executable in a Bubblewrap mount, PID, network, user and IPC namespace. It supplies the exact verified bytes through a sealed memory file, closes unrelated inherited descriptors, clears the environment, drops capabilities and makes the worker root read-only. The root contains the worker and individual system runtime libraries. The broker owns the database and assigns the namespace before it reads the first IPC request. Every state operation, including preconditions, runs against that identity. The trusted host process and the OS remain part of the security boundary. [Linux launcher](../sdk/host-plugins/src/module/linux.rs) · [Bubblewrap security model](https://github.com/containers/bubblewrap#sandbox-security)

The worker launcher requires Linux user namespaces, Bubblewrap with `--disable-userns` and `--ro-bind-data`, and Python 3 for descriptor setup. Run the standalone state and protected-state worker commands as a non-root service account. The interface launcher also supports a root service that selects an explicit non-root worker account. Signed providers and consumers can receive per-package outbound networking and encoder access. [Worker media configuration](plugin-interfaces.md#send-stream-packets-and-use-a-hardware-encoder) Sandbox setup errors fail launch. Other operating systems return an unsupported-backend error for external workers. The built-in pairing service has Linux and Windows protected-storage backends.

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

### macOS provisioning

Launch the desktop host from the signed-in user's unlocked Mac desktop. A separate SSH session may lack access to that user's Keychain. The SDK uses the user's default local [macOS Keychain](https://developer.apple.com/documentation/technotes/tn3137-on-mac-keychains) for the host identity and, once configured, the web console account. Keychain access controls apply to the host application. Use the same account, Keychain and application signing identity after upgrades. If macOS requests access, verify the requesting application before granting it.

The SDK serializes credential changes across processes with an empty private file at `~/Library/Application Support/org.streaming-sdk.host.protected.lock`. The file contains no credentials. This macOS backend serves the built-in host only.

For controller input, place the signed [MacUSBIP app](https://github.com/tarekwasfy01/MacUSBIP/releases) at `/Applications/USBIP Client.app` or bundle it in the host app at `Contents/Helpers/USBIP Client.app`. Enable the host controller setting and grant controller access to the paired client. The [SDK provider](../sdk/modules/usbip/README.md) attaches a [virtual controller](macos.md#controller-setup) per active slot over localhost. The desktop package includes the receiver and its notices. Existing Moonlight clients can send normal controller packets. Connections release their controllers on disconnect. For [device forwarding and waveform haptics](usbip.md), opt in separately. Without the signed receiver, the host omits controller support and keeps the other granted inputs available.

## Pairing database upgrades

Stop the old pairing process before upgrading. Core keeps paired client certificates in its ordinary private SDK namespace under `devices/<sha256-of-certificate>`. The host ID, TLS certificate and private key form one protected record. Only its locator and public fingerprint are kept alongside the device records.

On first startup, core validates the legacy key and its certificate, writes the protected record, reads it back, then retires the legacy table in a transaction. A retry after interruption reuses the same locator and identity. A missing committed identity, a mismatched certificate, or an unavailable protected store fails startup. Existing Moonlight clients keep their certificate pin. Back up the ordinary pairing database and the corresponding protected store together. On macOS, use a system backup that preserves the user's Keychain. Protect any pre-upgrade backups that still contain the old key. [Core migration](../crates/vibeshine-core/src/identity.rs)
