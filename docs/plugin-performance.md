# Measure Amaterasu video latency

Use the same build options, selected provider, GPU and driver, capture mode, codec, frame rate and workload in each run. Record both repository revisions, local changes and the executable digest. Check the actual encoder selection in the host log. Repeat the baseline before changing a plugin to estimate run-to-run variation.

## Record one run

1. Add `STREAMING_VIDEO_TRACE_SECONDS=150` to the test host's environment before startup. Keep its database and log directory private. The setting is off by default.
2. Stream moving content for the full 150 seconds. The collector starts timing when it receives the first terminal video flow. Each process creates one `video-<run>.jsonl` in `DATABASE.logs`. Check that its last line contains `"finished":true` before stopping the host.
3. Save the trace alongside the configuration and test notes. Start a fresh host for each recording. Unset the variable for ordinary playback and repeat key checks without recording.

Skip the first 30 seconds per run and compare the separate reports in input order.

```sh
python3 scripts/plugin_performance.py baseline-1.jsonl baseline-2.jsonl candidate.jsonl --warmup 30
```

The export accepts 1–3600 seconds, keeps at most one million terminal video flows per process and counts excess rows as lost. It contains timing, numeric IDs and outcomes only. A separate writer drains a bounded queue with periodic checkpoints. The operator manages retention.

## Read the results

Each group covers one stream instance, frame budget and clock origin. Instance IDs are local to a process. Check `first_us` and `last_us` for actual coverage relative to the first terminal flow. The recording timer continues through pauses. A finished file can still contain a short session.

- `presentation` starts at the host presentation timestamp. Compare `output_us` across runs in this group for presentation-to-encoder-output latency.
- `capture_observed` starts when the host first observes capture because the presentation timestamp was unavailable or unusable.
- `output_observed` starts at encoder output when no matching capture flow was retained. This group measures downstream timing only.

Stages are elapsed microseconds from that group's origin. `submit_to_output_us` is the difference between encoder submission and observed output. `ready_us` only appears when transport readiness was deferred. `socket_us` ends at local socket acceptance. Client presentation requires a separate measurement.

Percentiles use nearest rank over completed flows with both endpoints available. Check sample counts and missing markers alongside outcomes and the count over the host frame budget. Replaced and discarded frames still count toward outcomes. Compare identical paths across paired runs. A single percentile cannot establish performance parity.

A missing final checkpoint, lost observations or no completed samples produce a report and exit code 1. `diagnostics_dropped` is process-wide and includes other diagnostic events since host startup. `export_dropped` counts lost video rows. Invalid input returns 2. The ordinary console diagnostics report groups slow incidents and cannot supply full-frame percentiles.

## Compare signed playback

Use a non-root Linux account with Bubblewrap, readelf, FFmpeg with libx264, cached locked Cargo dependencies, and the independent Moonlight codec receiver. Set `VIBESHINE_TEST_MOONLIGHT_CODEC_ORACLE` to the receiver executable. Run from the checkout with a new private output directory.

```sh
python3 scripts/worker_playback.py /tmp/amaterasu-worker-comparison --pairs 5
```

The harness records build hashes and order. It alternates the built-in encoder, a signed User tint, a signed encoder and their combination on the same synthetic CPU source. It separately checks the production Remote Input black frame, a withdrawn worker and live revocation with and without the effect. This is a local transport and decoder test. The test-only source exercises desktop color processing without capturing a real desktop.

Compare time to first picture and encoder timing separately. The steady-state timer excludes the handshake picture. The trace begins at output observation and ends at the socket. Process CPU includes preparation, receiver and validation. A completed trace does not establish presentation-to-output latency or game pacing. Pair GPU trials independently using the [PyroWave](../sdk/modules/host/encode-pyrowave/README.md) and [NVENC](../sdk/modules/host/encode/src/nvenc/linux/convert/README.md) checks.

## Qualify plugins on Windows x64

Use a disposable Windows test host. Build from reviewed sources, record both revisions and hash the executables and DLLs before transfer. A Root image gets the host account's native authority. Use an administrator-controlled directory for privileged runs, including the scripts, dependencies, working directory and output parent. Never stage untrusted packages here. The runner checks its existing account. It does not elevate, create users or manage services.

Build release fixtures with the Windows FFmpeg dependencies from the [Windows CI job](../.github/workflows/network-decision.yml). For a cross-build, use the project build helper and the same Windows target on every command. Native Cargo commands follow.

```powershell
cargo test --release --locked --manifest-path sdk/host/Cargo.toml --no-run --message-format=json --lib -p streaming-worker-windows
cargo test --release --locked --manifest-path sdk/host/Cargo.toml --no-run --message-format=json --lib -p streaming-sandbox --features security
cargo test --release --locked --manifest-path sdk/host/Cargo.toml --no-run --message-format=json --lib --test combinations -p streaming-security
cargo test --release --locked --manifest-path sdk/modules/Cargo.toml --no-run --message-format=json --lib -p streaming-host-audio
cargo test --release --locked --manifest-path sdk/host-plugins/Cargo.toml --no-run --message-format=json --lib -p streaming-host-plugins --all-features
cargo test --release --locked --manifest-path sdk/host-runtime/Cargo.toml --no-run --message-format=json --lib -p streaming-host-core -p streaming-host-module-state --test worker_isolation --test admin_display --test permissions --test mixed_authorities --test session_worker
cargo build --release --locked --message-format=json --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-module-state --example qualification_worker
cargo build --release --locked --message-format=json -p vibeshine --example plugin_baseline
cargo test --manifest-path sdk/host/Cargo.toml --release --locked --no-run --message-format=json --lib --features worker
cargo build --manifest-path sdk/host/Cargo.toml --release --locked --message-format=json --features worker --example session_hooks --example session_processing --example frame_plan --example encoder_policy --example client_primary --example client_dialect --example client_extension --example client_listener --example client_menu --example client_text --example client_access --example client_stages --example native_provider --example qualification_prepare
```

For each Cargo artifact with a nonempty `executable` and target kind `lib`, `test` or `example`, copy that executable into a fresh bin directory as `<target.name>.exe`. Include the matching runtime DLLs and `libopus-0.dll`. In particular, `admin_display.exe` is the host integration test. Check hashes again at the destination. Keep the bin directory separate from test scratch data.

Two comparisons are optional in full Desktop mode. Only supply locally
reviewed builds. These tests deliberately run a reference outside the
sandbox. Add `-CompareTrustedX264` with [isolated-x264.exe](../sdk/host/examples/isolated-x264/README.md)
or `-CompareTrustedSessions` with [the session adapter and two C fixtures](../sdk/host/portable/session/isolated-session.md#check-a-reviewed-local-build).
They cannot be combined with elevated, System, performance or isolation-only
qualification. Verification checks the selected evidence and independently
decodes the x264 keyframes when present.

Run the [suite](../scripts/qualify_windows_plugins.ps1) and [verification](../scripts/verify_windows_plugins.py) once for each identity. Choose `Desktop` for a non-elevated interactive user, `Elevated` for an elevated administrator, and `System` for LocalSystem in session zero. Use a fresh PowerShell process for each run and follow the host's script policy. Use a new output directory each time. Run verification on the collected files with Python 3.10+ and FFmpeg.

```powershell
powershell.exe -NoProfile -File scripts/qualify_windows_plugins.ps1 -Mode Desktop -Bin .\bin -OutputDirectory .\desktop
python scripts/verify_windows_plugins.py .\desktop
powershell.exe -NoProfile -File scripts/qualify_windows_plugins.ps1 -Mode Desktop -Bin .\bin -OutputDirectory .\desktop-perf -Performance
python scripts/verify_windows_plugins.py .\desktop-perf
```

To check AppContainer separately, build just the release targets `streaming_worker_windows`, `streaming_host_plugins`, `worker_isolation`, `permissions` and `qualification_worker`. Use the same account and staging rules. This focused run skips native full-trust plugins, media tests and benchmarks.

```powershell
powershell.exe -NoProfile -File scripts/qualify_windows_plugins.ps1 -Mode Desktop -Bin .\bin -OutputDirectory .\sandbox -IsolationOnly
python scripts/verify_windows_plugins.py .\sandbox --isolation-only
```

The [v3 probe](../sdk/host-runtime/crates/module-state/tests/worker_isolation.rs) keeps one signed package and deployment. It starts with private storage, adds a file read, file write, TCP destination and UDP destination one at a time, then revokes access and starts again with private storage only. The host checks fresh random bytes, the resulting file and both loopback receivers. Direct file access and direct network delivery must remain blocked throughout. The file check applies to the private test directory. Windows paths with different access control lists can behave differently.

The full functional run also checks scoped Admin display access on a test adapter, signed PLAY plans with client and seat restrictions, control and launch defaults, and Opus. The runner exports the first and resumed pictures for the separate decoder check. Desktop must refuse a Root approval. Privileged runs also check native provider and layer pins, revocation, and the [mixed graph](../sdk/host-runtime/crates/module-state/tests/mixed_authorities.rs). Each withdrawal leaves both other roles usable. Reapproval alone cannot revive a stale endpoint.

Keep profiles separate. Each performance series uses five fresh processes per workload. For prepare, compare the same typed request and response over built-in dispatch and three independently signed deployments of the SDK example. Each trial rotates order for 64 warmups and 512 measured rounds. A separate Admin probe reads the session snapshot. The User workload uses the Linux comparison below. The verifier reports median trial p99 and the average within-trial change in microseconds. Check the raw trace and hook samples alongside each report. These tests exclude worker startup, live input devices, GPU capture, game pacing and client presentation.

After the runs, check worker exit, staging and profile cleanup. Preserve the reports and synthetic frames. Keep live databases, sessions and services separate from the test.

### Check LAN and Internet grants on Windows

This optional check sends ordinary `example.com` A queries to two resolvers on port 53. Use a private LAN resolver and a reachable public resolver. Either can use IPv4 or IPv6. Pass link-local addresses with a numeric interface index, such as `fe80::1%16` (use `%%` for a literal percent in a batch file). Use the actual interface index from Windows. The host must receive valid TCP and UDP answers from both before and after the run. No routine test contacts either destination.

Use the same private staging and account rules as above. Set `VIBESHINE_TEST_QUALIFICATION_WORKER` to the absolute path of `qualification_worker.exe`. In a separate administrator session, use an idle Windows Packet Monitor with no existing filters. Add a filter for each resolver with `pktmon filter add <name> -i <host-ip> <resolver-ip> -p 53`. In a fresh directory run `pktmon start --capture --comp nics --pkt-size 86 --log-mode memory`. Omit the zone index from the monitor filters. The verifier needs the UDP transaction ID and TCP flags. Restrict access to the trace because background DNS traffic can share these endpoints.

Run the following from the account under test, substituting the two resolver addresses in **cmd.exe**. Require exit code zero.

```bat
worker_isolation.exe --dns-egress LAN_ADDRESS PUBLIC_ADDRESS > probe.out 2> probe.err
```

Stop the monitor and remove the temporary filters even on failure. Check for lost events. Export the trace with `pktmon etl2pcap PktMon.etl --out adapter.pcapng`. Run the [offline checker](../scripts/verify_windows_egress.py) with Python 3.10+ and TShark.

```sh
python3 scripts/verify_windows_egress.py probe.out adapter.pcapng --save-events events.json
```

The signed worker checks the DNS reply ID, question, response code and presence of answers on each approved TCP or UDP connection. The checker independently requires the ordered host controls and approved transfers with matching replies. Direct TCP must return WSAEACCES. A successful UDP send can still be dropped, so the checker rejects any direct test ID at the adapter. An incomplete trace, unrelated TCP traffic or retransmissions can invalidate a run. Repeat on a quiet network. The saved events can be checked again in place of the capture without TShark.

### Check HTTPS on Windows

The [HTTPS fixture](../sdk/host-plugins/tests/fixtures/https_host.rs) requires an unused IPv6 loopback port 443 and public IPv4 HTTPS access to `example.com`. Build the `streaming-host-plugins` library tests as above and run `cargo build --release --locked --manifest-path sdk/host-plugins/Cargo.toml -p streaming-host-plugins --example https_worker --message-format=json` to locate the worker executable. Use the same private staging rules. Run this test separately for each identity.

```powershell
$env:STREAMING_TEST_HTTPS_WORKER = (Resolve-Path .\bin\https_worker.exe).Path
.\bin\streaming_host_plugins.exe --ignored --exact module::backend::https_test::appcontainer_https_permissions --test-threads=1 --nocapture
```

Require one passing test. The host checks both servers before and after the grant sequence. The signed worker attempts both direct and brokered connections. Direct Internet connections must return Winsock 10013. IPv6 loopback can also time out. The local server must accept exactly the two controls and two authorized requests. Only the specific approved connections can complete a certificate-verified TLS handshake and receive HTTP 200. The client trusts the temporary localhost certificate only for the IPv6 test endpoint. No system trust store changes are needed.

The host runs the signed consumer through `SessionInterfaces::run_consumer_with_media`. Inside AppContainer, rustls reads and writes the SDK's TCP `StreamingSender` directly. The private state store carries test configuration and results only. IPv6 loopback does not establish public IPv6 connectivity.

To recheck both runs together, save the HTTPS test's standard output in UTF-8 as `https.out` and use the saved DNS events.

```sh
python3 scripts/verify_windows_egress.py probe.out events.json --https https.out
```

### Check HTTPS on Linux

Run as a non-root user with Bubblewrap, IPv6 loopback and public IPv4 HTTPS access to `example.com:443`. This opt-in test uses the same [signed worker](../sdk/host-plugins/tests/fixtures/https_worker.rs) and production session API as the Windows test. The host binds two temporary ports on `::1` and uses a fresh database. No changes to the system trust store or installed permissions are needed.

```sh
codex-project-build cargo build --offline --locked --release --manifest-path sdk/host-plugins/Cargo.toml -p streaming-host-plugins --example https_worker
STREAMING_TEST_HTTPS_WORKER="$(codex-project-build cargo-dir)/release/examples/https_worker" \
  codex-project-build cargo test --offline --locked --release --manifest-path sdk/host-plugins/Cargo.toml -p streaming-host-plugins --lib -- \
  --ignored --exact module::backend::https_test::linux_https_permissions --nocapture --test-threads=1
```

Require one passing test. The host must get a certificate-verified HTTP 200 from all three endpoints before and after the test. Direct worker connections must fail even after approval. With only private storage, the worker has no network channel. Approving the first loopback port must leave public HTTPS denied. Adding public HTTPS must still leave the second loopback port denied. Each approved connection must return HTTP 200 through the SDK. Withdrawal must refuse launch, and restoring private storage alone must leave the network channel unavailable.

## Measure User processing on Linux

Run as a non-root user with Bubblewrap and the locked dependencies available. From the host checkout, build the signed test's SDK worker and run one release comparison.

```sh
(cd sdk/host && codex-project-build cargo build --locked --offline --release --features worker --example session_processing)
export VIBESHINE_TEST_PROCESSING_WORKER="$(cd sdk/host && codex-project-build cargo-dir)/release/examples/session_processing"
codex-project-build cargo test --locked --offline --release --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-core --lib signed_processing_latency -- --ignored --nocapture --test-threads=1
```

The [fixture](../sdk/host-runtime/crates/core/src/moonlight/extensions/tests/processing_perf.rs) prints a `PROCESSING` JSON record. The 128 paired PLAY samples in `play_setup_ns` include all four plan requests on the signed route. They exclude registration, worker startup and game creation. Each phase alternates the order of the unconfigured and signed routes, checks the outputs, then repeats on the same providers after revocation. For direct pointer, stick and 5 ms stereo work divide the recorded batch time by the corresponding `batch` value. Queued stick and feedback samples are individual in-memory round trips. Report the first withdrawn operation and synchronous revoke separately. Repeat in fresh processes on an idle machine and compare paired run percentiles. These timings exclude physical devices, codecs, game launch and client latency.

## Repeatable component checks

Run these separately on an idle test host. On a checkout without the local build helper, use Cargo and its target directory.

```sh
codex-project-build cargo build --locked --release --example plugin_baseline
out=$(codex-project-build cargo-dir)
for depth in 0 1 3; do
  "$out/release/examples/plugin_baseline" 15000 "$depth" 1000 > "layers-$depth.csv"
done
```

Each timed sample sends an eight-byte token through capture and video workers with the selected number of hooks per stage. The harness checks hook order and token identity outside the timer. Discarded warmup samples precede the CSV. This measures scheduling, queues and callbacks. It excludes codec work, OS isolation and GPU transfer.

For an offscreen GPU comparison set `STREAMING_PYROWAVE_LIBRARY` to the selected runtime and `STREAMING_TEST_PYROWAVE_ADAPTER` to the render node. The following Linux test submits a repeated DMA-BUF pattern at 157 fps. It measures submit through poll at 1440p output, with alternating 1440p and 4K sources. Each leg warms up for 32 frames.

```sh
PYRO_SAMPLES=785 PYRO_PACED=1 codex-project-build cargo test --locked --release \
  --manifest-path sdk/modules/Cargo.toml -p streaming-host-encode-pyrowave --lib actual_dmabuf_downscale_157 -- --ignored --nocapture
```

To exercise the trace writer with a local stream, build the [independent receiver](apollo-compatibility.md) and set `VIBESHINE_TEST_MOONLIGHT_CODEC_ORACLE` and `STREAMING_TEST_FFMPEG` to the executable paths. Use an empty, private directory for the trace.

```sh
trace_dir=$(mktemp -d)
VIBESHINE_TEST_VIDEO_TRACE_DIR="$trace_dir" STREAMING_VIDEO_TRACE_SECONDS=1 \
  codex-project-build cargo test --locked --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-core --lib \
  tests::remote_sessions::vibeshine_input_delivers_continuous_black_video_without_a_desktop \
  -- --exact --ignored --nocapture
python3 scripts/plugin_performance.py "$trace_dir"/video-*.jsonl
```

This synthetic black stream can use the output-observed clock. Qualify actual capture, gameplay, frame editing and multi-seat interference separately.
