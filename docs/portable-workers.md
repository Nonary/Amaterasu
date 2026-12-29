# Run one signed SDK worker in both hosts

The C++ host can use an existing SDK 0.7 session worker through a **trusted
broker library**. The [Linux example](../crates/vibeshine-host/examples/portable_workers.rs)
exports the portable session ABI and delegates preparation, events and cleanup
to Vibeshine 2's `SessionPlugins`. The broker runs in the host process with
the host's authority. The signed [controller worker](../sdk/host/examples/session_hooks.rs)
runs separately in the [usual sandbox](module-state.md#isolation-boundary).
It receives its own settings, private state and the current session snapshot.

## Verify both hosts on Linux

Use a non-root account with the normal worker sandbox prerequisites, Cargo
and OpenSSL 3. Build the original host's `test_component_portable_session`
with `BUILD_TESTS=ON` and `VIBESHINE_PORTABLE_SDK` pointing at this checkout's
`sdk/host/portable`. Build the Vibeshine 2 test binary with
`cargo test --locked --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-core --lib --no-run`. Set `LEGACY_TEST`
and `V2_TEST` to those executables, then run from this checkout.

```sh
python3 crates/vibeshine-host/tests/portable-workers.py \
  --legacy "$LEGACY_TEST" --v2 "$V2_TEST"
```

The [test](../crates/vibeshine-host/tests/portable-workers.py) builds the
unmodified SDK example in release mode, signs it with a temporary key,
and exercises local permission decisions in a private test database.
SQLite write-ahead logging lets the broker check permissions while the
worker updates that database. Expect warnings while approval is pending,
after denial or revocation and when the test removes the signature.

Both host components apply the approved profile's 2,400 stick deadzone,
70% rumble and 60% PCM haptics. The worker's private connection count
reaches one after the C++ test and two after the Vibeshine 2 test.
The test checks the package and library hashes across both runs.

This is a component test. It leaves installed hosts and their approvals
alone. The library accepts only the [example graph](../sdk/host/examples/session_hooks.json)
in the private directory selected at compile time by
`VIBESHINE_PORTABLE_WORKER_DIR`. The test prefers `/dev/shm` when available,
honors `TMPDIR` and deletes its temporary directory on exit.
For an installed Vibeshine 2 host, use the existing
[signed worker configuration](session-hooks.md) directly.
