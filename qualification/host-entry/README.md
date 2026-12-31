# Production host entry qualification

The [Linux and Windows packages](../../docs/frozen-shell.md) use the signed entry. These tests invoke the `amaterasu_start_v1` entry directly in a separate process. The test driver supplies a signed selection and a readiness callback. It does not exercise the installed shell's store, supervision, recovery or trust pin. Passing this test cannot authorize a release or a shell replay status.

## Trust and state

The original archived shell pins the SHA-256 of a test root document. Its release role signs complete selections. Its native, console and pairing roles each sign their own artifacts. The existing SDK channel configuration in [channels.json](../../updates/channels.json) applies after the host starts. The two sets of public keys are different. A replacement root must be authorized by both the previous and next root quorums. Never place a signing key in Git, the test bundle or a running host.

Each trial generates disposable test keys and verifies the signed objects and imports locally. The second offer contains only `host.pairing-policy` and the signed metadata. The input host and console bytes stay fixed. A deliberately overprivileged data descriptor must fail before readiness. The host validates the data contracts and never loads a different web directory or jumps to an installed bundle when running the selected entry. Native code has the privileges of the host. The pairing document can change queue capacity and expose a bounded number field. It cannot enable pairing, authenticate a peer or grant permissions.

A compatibility host initializes a fresh ordinary database, a paired client and an administrator. The candidate opens the same state, serves the exact selected index and must answer discovery before confirming readiness. The tests count pending PIN requests and check the excess request's wire result. Capacity changes from two to three. A saved choice of one becomes dormant on rollback and returns on reactivation. The linked host must still recognize the same identity and paired client afterward.

## Linux x64

Run from the repository root with the pinned SDK, cached dependencies, Chromium, Node, Python with cryptography, Bubblewrap, OpenSSL, patchelf and binutils. Use a fresh private staging directory outside the checkout. This recipe targets the Arch build host.

```bash
npm ci --prefix web
npm run build --prefix web
codex-project-build cargo build --locked --offline -p vibeshine-host -p vibeshine-module-state --bins
work=$(mktemp -d)
python3 -B qualification/host-entry/build_linux.py "$work/native"
bash qualification/host-entry/entry-test.sh "$work/native/image"
```

The producer stages private dynamic libraries from the pinned sources. It checks the external lockfile entries, links one bundled SQLite and one AWS-LC runtime, follows ELF dependencies and emits a local graph. Private Rust interfaces depend on the compiler, lockfile, features and build configuration. For changes to these interfaces, qualify mixed imports before signing and change the link identifier for incompatible builds. The test checks each selected library against the running process mappings. A headless browser saves and reloads the setting and the host must enforce the value on the wire. This loopback namespace has no capture or input hardware.

## Windows x64

Use the same web build and the MinGW x64 output containing the compatibility executable and `amaterasu_host.dll`. Prepare the fixture on the producer with LLVM tools. This direct Cargo fixture links the SDK providers into one DLL and exercises independent policy and console selection. The [production Windows build](../production-v1/README.md#native-delivery) creates separate native libraries. Qualify those with the installed launcher.

```bash
codex-project-build cargo build --offline --locked --target x86_64-pc-windows-gnu -p vibeshine-host -p amaterasu-host-entry
bash qualification/host-entry/windows-fixture.sh "$(codex-project-build cargo-dir)/x86_64-pc-windows-gnu/debug" "$MINGW_BIN" "$work/windows"
```

Transfer only the private trial archive to a fresh test directory and verify its SHA-256 against the value printed by the producer before unpacking. From there run `python -IB entry_test.py` using elevated x64 Python 3.12 or later with cryptography. Use a test machine with a pre-existing protected store, no desktop network consent and free loopback ports 48984, 48989 and 48990. The native test helper checks that its randomly allocated locator and new account were absent before use. It verifies continuity without exporting the protected values and retires only those records in cleanup. Verify the cleanup events, then remove the test directory.

## Outstanding release evidence

Keep the reference archives and CI pins unchanged. New selections for the original executable need its authorized signers. A separately provisioned production executable would be a new baseline and needs a separate decision. For release qualification, demonstrate installed activation, failed-start recovery, key rotation, mixed provider delivery and streaming, independent provider addition and removal, and installer and hardware recovery on the production package. Verify macOS separately. The archived prototype trials cover different code.
