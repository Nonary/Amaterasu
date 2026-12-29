# Set up Vibeshine VKMS on Linux

Virtual Screen uses Vibeshine’s `vibeshine_drm` kernel module, managed virtual display pool, and leased color-frame export ABI. [Pinned libvirtualdisplay source](https://github.com/Nonary/libvirtualdisplay/commit/40ae76f0bd2ee773379ee6c6bab2a29fa51b7933)

Use the built-in **Plugins** page or run the following command as the core service account to see whether the driver and pool are available.

```sh
/usr/local/libexec/vibeshine2/vibeshine-core drivers check
```

Driver readiness covers the running module and enabled pool. The capture check below additionally verifies the selected connector, its owner, and frame export. An unavailable driver leaves the configuration console accessible.

## Install a standalone driver

For a host without an existing Vibeshine DRM installation, use Linux 6.16 or later with systemd, kmod, DKMS, the headers for the running kernel, its matching kernel build toolchain, a C++20 compiler, curl and patch. On a host that enforces kernel module signatures, configure DKMS signing and key enrollment using the distribution’s instructions.

Run the installer from the trusted Vibeshine checkout as a local administrator. It verifies the SHA-256 digests of the pinned upstream archive and the bundled patches, applies them without fuzz, and registers DKMS with automatic rebuilds for later kernels. It installs the upstream display pool and connector-control broker under Vibeshine v2’s service names. It leaves activation to the operator. It refuses an installed alternative build, an active alternative module or an existing native display-pool service.

```sh
sudo bash packaging/linux/install-vkms
```

The DRM compatibility patch adapts [libvirtualdisplay PR 4](https://github.com/Nonary/libvirtualdisplay/pull/4)
by [PhoenixtheII](https://github.com/PhoenixtheII) and the KWin baseline changes to this capture-specific
source. Kbuild checks state creation, writeback and DMA-BUF mappings against
each target's headers. Install matching headers for each kernel you use.
The pinned revision and capture ABI stay unchanged.

### Upgrade the previous standalone driver

The installer upgrades either standalone `next-frame1` or `next-frame2` to
`1.5.0.vibeshine2.40ae76f0.next.frame3`. Arch splits the source directory
name at the final hyphen, so keep hyphens out of driver versions.
Schedule this while the virtual display is idle. End streams and compositor sessions
using the pool. Stop the
`vibeshine2-virtual-capture.socket`, all `vibeshine2-virtual-capture@` broker
instances, `vibeshine2-vkms-control.socket`, all `vibeshine2-vkms-control@`
instances, and `vibeshine2-vkms.service`,
then unload `vibeshine_drm` using the distribution's module tools. Confirm
that it is unloaded. The installer checks these conditions; it does not stop
services or unload the module.

```sh
sudo bash packaging/linux/install-vkms --upgrade-standalone
```

The upgrade verifies the previous sources against a reconstruction from the
pinned archive and patches and builds the replacement for the running kernel
first. Other kernels retain their installations. After success the installer
archives idle old sources under `/usr/src/vibeshine2.retired.*/`, outside the
Arch hook's scan. It retains sources with remaining DKMS registrations and
warns that Arch may try to build the obsolete version. Repeat the explicit
upgrade on those kernels before retiring their installations. If installation
fails, the installer attempts to reinstall the previous version
for the running kernel and reports a failed restoration. Do not restart the
pool until the installed module version has been checked. Retrying an upgrade
with the retained previous tree also requires `--upgrade-standalone`. The
installer still refuses other distributions or modified previous sources.

Assign the connector-control socket to the non-root OS account that runs Vibeshine core. Run `sudo systemctl edit vibeshine2-vkms-control.socket` and replace `1000` with the UID of that account.

```ini
[Socket]
SocketUser=1000
```

```sh
sudo systemctl enable --now vibeshine2-vkms.service
```

When an existing Vibeshine or Amaterasu installation already has a compatible driver and pool service, use that installation’s provisioning. Keep one distribution in charge of the module and pool. For capture, restrict its control socket to the trusted core account. For the upstream `vibeshine-vkms-control.socket` unit, use `sudo systemctl edit vibeshine-vkms-control.socket` to set `SocketUser=` to the core account and `SocketMode=0600` in `[Socket]`, then restart the control socket. This replaces group access to the virtual display pool.

## Install the capture broker

From the Vibeshine checkout, build the broker and install its binary and the system socket units.

```sh
cargo build --manifest-path sdk/modules/Cargo.toml --locked --release -p streaming-host-virtual-screen --bin streaming-host-virtual-screen-capture
sudo install -D -m 0755 sdk/modules/target/release/streaming-host-virtual-screen-capture \
    /usr/local/libexec/vibeshine2/streaming-host-virtual-screen-capture
sudo install -m 0644 packaging/linux/vibeshine2-virtual-capture.socket \
    packaging/linux/vibeshine2-virtual-capture@.service /etc/systemd/system/
sudo systemctl daemon-reload
```

The socket defaults to root ownership. Run `sudo systemctl edit vibeshine2-virtual-capture.socket` and give it the same `[Socket]` and `SocketUser=` lines from the previous step. Use the trusted non-root OS account that holds the display lease.

```sh
sudo systemctl enable --now vibeshine2-virtual-capture.socket
```

Both `/run/vibeshine/vkms-control.sock` and `/run/streaming-host-virtual-screen/capture.sock` as seen by the broker must be owned by the same trusted non-root UID with mode `0600`. The broker checks both socket grants and the current connector lease before exporting a frame. A group-shared control socket blocks capture. Kernel frame export privileges are scoped to the system broker. For a dedicated shared-pool control listener, install the [capture service grant drop-in](#use-a-private-endpoint-with-the-machine-pool) so the capture broker sees that listener at its expected path.

For packed NVIDIA tiled buffers, the broker can copy the native allocation
on the GPU while a driver lease pins the exact presentation. It compares the
presentation sequence, timestamp and complete plane layout before copying.
The broker can send a fresh, read-only destination and its SDK acquire
fence while the copy is in flight. Consumers must wait for successful fence
completion before reading pixels. If the worker cannot duplicate the
descriptors for early delivery, it waits for completion before delivery.
The broker retains the source guard until EGL confirms completion, even on
disconnect. Once EGL confirms a successful copy, the broker releases the scanout
lease before destroying the completed copy's EGL and GBM objects. This lets the
next display commit proceed even if the driver blocks during cleanup.
The broker preserves the source timing, color and gamma metadata. After
completion, the worker can prepare one fresh destination while waiting
for the next frame. A size or format change discards that unused destination.
If preparation fails, the next copy allocates on demand. Buffers sent to the
consumer are never recycled by the broker. A separate worker keeps
GPU initialization and retirement outside the capture socket's response
deadline.
When systemd stops a capture connection, the broker closes the capture socket
and stops taking new frames. Systemd gives the broker one second to retire and
leaves it running if it still holds a source lease. The broker releases the
lease once the GPU confirms the read has finished. One host-wide, root-owned
snapshot gate serializes GPU initialization and copies. An idle connection
keeps its prepared context and releases the gate. A fenced delivery keeps
the gate until EGL confirms retirement. Another connection can retry the
same presentation without consuming it or waiting on the socket. If the gate
stays busy for two seconds, the broker explains the contention and offers the
guarded driver descriptor to compatible consumers. An indeterminate or timed-out
copy reports a capture failure so the host can assess another route without
releasing an uncertain source lease.

Concurrent NVIDIA monitors need the updated capture broker on every connection.
An older broker holds the gate for its entire connection. Let streams using
that version finish normally before qualifying concurrent monitors.

Build this path with the `egl`, `glesv2`, `gbm` and `libdrm` development
libraries available to pkg-config. The packaged capture broker grants the
NVIDIA frontend device class for EGL. If GPU copying is unavailable, the
broker logs the reason and can return the protected driver descriptor to
consumers that support direct import.

Dedicate the pool to that trusted graphical account and compositor. Capture includes whatever the compositor presents on the leased output. When moving a pool from a shared setup or another OS account, end the previous compositor and capture sessions so they release their DRM and GPU resources. Recreate the pool as administrator, then grant both sockets and a fresh display lease to the new account. The driver's connector disconnect updates display status asynchronously. Recreating the pool clears the previous scanout before the new account can capture it.

For v2 managed displays, the control helper records a monotonic capture
boundary on the root-owned connector owner file before connecting the output.
The capture broker may use a verified completed scanout after that boundary,
even if the display drew a single frame before the broker opened. This lets
an idle desktop or retained game start streaming without waiting for unrelated
screen activity. Replacing the owner file invalidates that boundary; old
helpers, external displays, and invalid or missing boundaries still require a
presentation after broker open. The grant, route and full-viewport checks do
not change. Update both the v2 control helper and the capture broker to enable
this behavior; no kernel-module change is required.

## Frame lease ABI

The standalone package reports DRM driver version 1.6 and supports `DRM_VIBESHINE_WAIT_FRAME`, private DRM command `0x05` (ioctl number `0x45`). A 168-byte request contains the 152-byte color frame record with ABI version `3`, followed by `after_sequence` (`u64`), `timeout_ms` (`u32`, at most 1000), and the required DRM connector ID (`u32`). Set the frame record's CRTC ID and clear its remaining input fields. The driver can reserve a waiting caller's frame when it publishes the completed flip, even when another asynchronous page flip has already queued.

`READY | LEASED | FULL_VIEWPORT` (`13`) supplies DMA-BUF and optional sync-file descriptors for the completed sequence. The driver checks that the selected connector is the CRTC's sole output and that the primary framebuffer covers the active mode exactly, without a crop, offset, rotation, reflection or additional scanout planes. `EMPTY` (`2`) describes a newer blank presentation, `UNSUPPORTED_VIEWPORT` (`32`) means the driver could not verify direct capture of the completed viewport, and `TIMEOUT` (`16`) means the wait produced no new result. These replies carry no descriptors. The timeout snapshot reports the latest sequence, which may have advanced without becoming available to lease. Probe support without reserving a frame with `after_sequence = u64::MAX` and `timeout_ms = 0`. A completed active route to another connector reports `ENOLINK`.

Compatible existing drivers continue to use the legacy notification and color export ioctls. On those drivers, repeated page flips can leave little time for the broker to acquire a lease between submissions.

The standalone driver's frame calibration query uses the leased DMA-BUF
descriptor to identify the exact presentation and its CRTC gamma LUT. The
result is immutable RGB16 data carried with that frame to the encoder. An
older driver with the legacy export path can supply calibration when its
pre-export CRTC observation matches the stable completed presentation. Older
publication-time drivers and capture brokers keep serving frames and expose a
warning if the provider cannot preserve calibrated capture.

## Manage a Virtual Screen for Desktop streams

With the standalone control helper and units from this checkout installed,
choose a dedicated connector under **Plugins → Virtual Screen capture**.
Automatic preparation and **Virtual display only** are enabled by default under
**Plugins → Virtual Screen management**. Turn off **Virtual display only** to
keep the local monitors active, or turn off automatic preparation to capture an
existing output. Core must run in the KWin graphical
session or inherit its Wayland and D-Bus environment, with `kscreen-doctor`
available. Start with a connector that is disconnected.

For each launch, the plugin acquires that connector and asks KScreen to enable
the advertised client mode as an SDR output with Vibeshine's resolution-based
recommended scale (for example, 250% at 3840×2160). In the exclusive layout,
KScreen disables the other active monitors in the same configuration change.
When another virtual output is already active, the worker leaves the other
outputs active and records why it used the extended layout. It still prepares
and verifies the selected connector for capture. The worker verifies the mode
and any exclusive layout twice before Core opens capture. On
stop or rollback, it restores the monitors it disabled before releasing the
connector. Core still requires an independently captured
and encoded frame before acknowledging PLAY. A rejected or cancelled launch
and a normal stop close the same broker connection. The helper releases its
own lease on EOF, including when Core exits before receiving the claim reply.

Core includes the width, height and refresh in millihertz in the connector
claim. The helper publishes the requested mode before connecting the output
so KWin sees it on the first hotplug. A helper that explicitly rejects the
request syntax or mode before acquisition can accept a plain claim on a new
connection. An uncertain reply never triggers a second claim. If publication
fails on an owned connector, Core verifies the advertised modes and reports
the fallback.

A pre-existing connected output is left to its current owner. The plugin reports
the fallback and Core attempts capture under the ordinary capture grant. A
compatible older control helper can still serve this existing-display path.
Automatic ownership needs the connection-scoped protocol and a socket service
that permits the connection to live through the stream. The standalone units
meet that requirement. When using the previously installed standalone driver,
rerunning its installer against the same package version refreshes the control
helper and units. Restart the control socket and its instances during an idle
maintenance window to load the new unit.

### Diagnose uneven host pacing on KWin

In the host graphical session, run `kscreen-doctor -o`. Check the **active**
mode and `Vrr` policy on the dedicated stream output. A client request for
116 FPS does not mean KWin is driving the virtual output at 116 Hz. On a fixed
119.88 Hz output, a game that just misses a refresh has to wait another 8.34 ms.
These gaps are already present in the source timestamps; a client jitter buffer
cannot recover the missing pictures.

If the driver advertises adaptive sync, note the old policy and try it on the
**leased virtual output only** (replace `Virtual-8` below). This is a persistent
KWin per-output setting, not a client VRR switch or a frame-rate limiter.

```sh
kscreen-doctor output.Virtual-8.vrrpolicy.always
kscreen-doctor -o
```

Compare the same game scene, codec, resolution, bitrate and client settings
before and after a reconnect. Record both delivered FPS and host pacing: a
lower but steadier frame rate may score higher. Allow the client's timing
history to fill before comparing. To undo the experiment, set `vrrpolicy` back
to its saved value (`never`, `automatic` or `always`). A fixed refresh the game
and encoder can sustain is another option if adaptive sync is unavailable.

For a repeatable encoder/transport control, run a fullscreen moving fine-detail
pattern on the active virtual output from the same Wayland session:

```sh
stage=$(mktemp -d)
c++ -O2 -fPIC tools/pacing/motion.cpp $(pkg-config --cflags --libs Qt6Gui Qt6OpenGL) -o "$stage/motion"
QT_QPA_PLATFORM=wayland "$stage/motion" Virtual-8 45
```

The window closes itself. Its draw count measures the pattern, **not** scanout
or client delivery. It replaces the visible game workload, so a smooth pattern
alone is not a passing game test.

## Use a private endpoint with the machine pool

When the machine's `vibeshine-vkms.service` owns the display pool, a dedicated
private endpoint can grant the v2 Core account access without changing the machine
control socket. The administrator owns the private unit configuration. The v2
helper installer does **not** create, replace, or enable the base units.

For a new private endpoint, install the reference units in
[`packaging/linux/shared-pool/`](../packaging/linux/shared-pool/) as root-owned
`0644` files under `/etc/systemd/system/`. Do not overwrite existing host units.
The reference control template expects the machine distribution's peer credential
wrapper, control helper, and `/run/vibeshine/vkms-leases` directory. Use that
installation's normal pool provisioning; do not also install a standalone v2 pool.

- Install `vibeshine2-core-control.socket` and `vibeshine2-core-control@.service`.
  Set `SocketUser=` in a `[Socket]` drop-in on the control listener to Core's
  trusted non-root UID. Keep `SocketMode=0600` and the root-owned parent directory.
- For capture, follow the build-and-copy steps for the
  [stock capture units](#install-the-capture-broker), but do not enable the socket
  yet. Apply the same `SocketUser=` setting to `vibeshine2-virtual-capture.socket`.
  Install the shared profile's `vibeshine2-virtual-capture@.service.d/control-grant.conf`
  under `/etc/systemd/system/` at that relative path. It binds the private control
  endpoint read-only over `/run/vibeshine/vkms-control.sock` **inside the capture
  connection service only**.

### Keep the listeners bootable

Enable the private control and capture listeners under `sockets.target` with
systemd's default dependencies. They only create the socket paths at boot; they
must not wait for the pool or DRM setup. Put `Requires=vibeshine-vkms.service`
and `After=vibeshine-vkms.service` on the `Accept=yes` per-connection
services instead. A client connection starts the pool if needed and waits for
it to be ready. The shared capture service also requires and waits for the
private control listener, and is `PartOf=` that listener so stopping it retires
capture connections.

For an existing installation, inspect both listeners' base units and drop-ins
with `systemctl cat`. Remove any pool or DRM setup requirements and ordering
from the files that add them to the listeners. If a capture socket drop-in
requires or orders itself after the private control socket, leave only the
`[Socket]` UID assignment there; the capture **service** grant owns that
relationship. Preserve the socket types, paths, `Accept=yes`, and UID/`0600`
settings. Preserve the capture bind mount and verify both connection services
have the above dependencies. An empty `After=` in a new drop-in cannot clear an
existing ordering edge; edit the originating file rather than disabling systemd's
default dependencies. Otherwise `sockets.target` waits for the listener, the
listener waits for the pool and its DRM setup, and DRM setup waits for
`basic.target`, which itself follows `sockets.target`. Systemd may drop the
listener start jobs, leaving them enabled but inactive.

After configuring or repairing the units, reload the definitions and start the
listeners (omit the capture socket if not installed):

```sh
sudo systemctl daemon-reload
sudo systemctl enable --now vibeshine2-core-control.socket vibeshine2-virtual-capture.socket
```

If already enabled, `systemctl start` is sufficient to bring inactive listeners
up without restarting the pool. Schedule socket restarts or ownership changes
for an idle window. Confirm both configured listeners are active and the socket
paths have the intended owner and mode; an active listener alone does not prove
that the pool is ready.

### Install the v2 connection helper

With the machine pool and private control listener running, install only the v2
control helper from a trusted checkout:

```sh
sudo bash packaging/linux/install-shared-pool-control
```

The installer checks the private control listener's UID grant and the loaded
control unit dependencies. It installs a separate helper and a drop-in for
`vibeshine2-core-control@.service`, and reloads the systemd unit definitions
without restarting the pool or either socket. New connections use the new helper.
Install it before opening v2 managed streams. The installer accepts matching
files from an earlier run, refuses to overwrite different files, and prints
rollback paths.

Core selects `/run/streaming-host-virtual-screen/control.sock` when present. It
requires a directory path that only root can modify, a socket owned by Core's
non-root UID with mode `0600`, and a root peer. A present but unusable private
socket fails control acquisition; Core does not retry the machine socket. If
the private socket is absent, Core uses `/run/vibeshine/vkms-control.sock` with
the same grant checks.

### Reuse an existing display

Vibeshine, Vibeshine 2, and Amaterasu can use the same display pool. If the
selected connector is already prepared and its lease belongs to the same Unix
UID, Vibeshine 2 can capture it through the independently authorized capture
broker. Reuse does not change the connector's mode, replace its lease, or
release it when the v2 stream ends. Only one controller should mutate a given
connector at a time.

A legacy lease records the owner's UID, not whether the owning session is
still active. An apparently stuck connector is not proof that its lease is
abandoned. For reassignment, retire the owning controller's stream, release
the connector through that controller, and verify that the exact connector is
disconnected before claiming it. If the owner cannot be confirmed, use a free
connector or coordinate recovery in an idle maintenance window; do not remove
the lease or reset the connector under a potentially active owner.

## Check a virtual display

Use a display already leased to the core service account or have that account lease an unused output for the test. Read the managed connector names before choosing the output. The `drm_name` value is the public DRM name used by the control socket and the capture settings.

```sh
cat /sys/kernel/config/vibeshine-drm/vibeshine/connectors/*/drm_name
ls /sys/class/drm/card*-Virtual-*
```

As the core service account, check and acquire a free connector. This example uses `Virtual-1` and needs `socat`. The lease belongs to the connecting account.

```sh
printf 'status Virtual-1\n' | socat - UNIX-CONNECT:/run/vibeshine/vkms-control.sock
printf 'connect Virtual-1\n' | socat - UNIX-CONNECT:/run/vibeshine/vkms-control.sock
```

Use the desktop session’s display controls to enable the output and present content to it. Configure **Virtual Screen** on the **Plugins** page with the matching card and public connector number. From the same non-root OS account, give the check the database used by the running console.

```sh
/usr/local/libexec/vibeshine2/vibeshine-core capture-check ~/.local/state/vibeshine2/core.sqlite
```

The check captures an already configured output and reports frame metadata. The two-second wait for a fresh presentation starts after capture and any configured observers have started. When the test account acquired a dedicated lease for this check, it can release that lease after its consumers finish.

```sh
printf 'disconnect Virtual-1\n' | socat - UNIX-CONNECT:/run/vibeshine/vkms-control.sock
```

### Qualify a managed PyroWave HDR launch on KWin

HDR and wide color gamut are separate output controls. The display engine
sets both on its owned connector and restores any settings it changed. The
capture path still requires a completed DRM presentation tagged BT.2020 RGB
with PQ metadata; the KScreen readback alone does not qualify a frame.

Use an unused, disconnected connector and the installed PyroWave library.
For an isolated measurement, run the test while the GPU snapshot gate is idle.
The test runs the managed PLAY path and requires a real coded HDR picture
without an SDR retry. It does not disable other displays.

```sh
STREAMING_TEST_CONNECTOR=7 STREAMING_TEST_SIZE=3840x2160 VIBESHINE_TEST_REQUIRE_HDR=1 \
STREAMING_TEST_PYROWAVE_ADAPTER=/dev/dri/renderD128 \
STREAMING_PYROWAVE_LIBRARY=/path/to/libpyrowave-shared.so \
cargo test --locked --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-core live_pyrowave_hdr_launch_qualifies_real_output -- --ignored --nocapture
```

### Qualify sustained capture

Run the opt-in test as the assigned non-root account against an already leased sandbox output. Keep the output presenting at a known cadence. To exercise publication-time capture, have the presenter submit its next page flip immediately after each completion. The test briefly holds a DMA-BUF to verify capture resumes after release, then samples five seconds of frames.

Set the expected native mode, DRM FourCC, color and minimum capture rate. This example checks a 60 Hz SDR output. For a 10-bit HDR presenter using XRGB2101010, set the FourCC to `XR30` and the color to `bt2020-pq`.

```sh
STREAMING_TEST_CONNECTOR=1 STREAMING_TEST_SIZE=640x480 STREAMING_TEST_FOURCC=XR24 \
STREAMING_TEST_COLOR=srgb STREAMING_TEST_MIN_FPS=55 \
cargo test --manifest-path sdk/modules/Cargo.toml --locked -p streaming-host-virtual-screen --test live_capture -- --ignored --nocapture
```

### Qualify capture through the selected encoder

On the same dedicated presenting lease, run the core integration test with
FFmpeg and ffprobe installed. It uses a temporary settings database, opens the
ordinary capture and encoder session, verifies each access unit against its
captured frame sequence and presentation time, and decodes five seconds of
video independently. The test requires the named route throughout the session.

```sh
STREAMING_TEST_CONNECTOR=1 STREAMING_TEST_SIZE=640x480 STREAMING_TEST_FOURCC=XR24 \
STREAMING_TEST_COLOR=srgb STREAMING_TEST_MIN_FPS=50 \
VIBESHINE_TEST_ENCODER_CODEC=h264 VIBESHINE_TEST_ENCODER_BACKEND=streaming.nvenc/nvenc \
VIBESHINE_TEST_ENCODER_ADAPTER=/dev/dri/renderD128 \
cargo test --locked --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-core --test live_encoder -- --ignored --nocapture
```

Use the qualified backend ID shown by `encode-check` and select the device on
the test host. Set `VIBESHINE_TEST_REQUIRE_ENCODER=1` to qualify only the
specified backend on the same live capture path. Set
`VIBESHINE_TEST_NVIDIA_SNAPSHOT=1` to verify each NVIDIA tiled copy uses a
read-only descriptor and a completion fence while retaining the first copy to
check that later copies use independent storage. Separate allowed FourCCs with
commas when the compositor can switch layouts, for example `AR24,XR24`.
Set `VIBESHINE_TEST_FIXED_CADENCE=1` to request frames at 60 Hz instead of
requesting the next frame as soon as the previous call returns.
For an HDR fixture set
`STREAMING_TEST_COLOR=bt2020-pq`, select
`XR30`, and use HEVC or AV1. Use the dedicated output's public connector
number in both capture tests.

To check NVIDIA snapshot preparation independently of a display lease, run
the following with the NVIDIA render node. The test paints generated colors,
reads them back across a mode change and checks that an earlier copy remains
unchanged. It also checks closure of an unused destination on shutdown.

```sh
stage=$(mktemp -d)
cc -O2 -Wall -Wextra sdk/modules/host/virtual-screen/tests/snapshot_target.c \
  $(pkg-config --cflags --libs gbm egl glesv2 libdrm) -o "$stage/snapshot-target"
"$stage/snapshot-target" --retirement-only  # Mocked EGL completion, no GPU required
"$stage/snapshot-target" /dev/dri/renderD128
```

### Check concurrent GPU snapshot workers

Use the snapshot target built above. This check alternates two prepared broker workers using a private
test lock. It sends red 10-bit and green 8-bit images through separate GPU
contexts and reads each copy back in the producer. No display lease is required.

```sh
STREAMING_TEST_SNAPSHOT_TARGET="$stage/snapshot-target" \
STREAMING_TEST_RENDER_NODE=/dev/dri/renderD128 \
codex-project-build cargo test --manifest-path sdk/modules/Cargo.toml --offline --locked -p streaming-host-virtual-screen --lib \
  independent_gpu_workers_copy_two_tiled_sources -- --ignored --nocapture
```

## Declare a plugin dependency

The SDK’s `drivers::DriverDependency` declares a driver by its registered ID and `Requirement::Required` or `Requirement::Optional`. Include these declarations in the worker package before signing it. The host reads the signed manifest before starting a state worker, interface plugin or capture observer. [Package and sign a worker with driver requirements](module-state.md#package-driver-requirements)

For a local deployment, the operator can add a `drivers` list under the interface plugin’s or capture observer’s `package` record. The host keeps a dependency required if either declaration requires it. Conflicting package-name hints make the package unavailable until they agree.

To declare another Linux module by its exact kernel name, use `linux.module.<name>`. The host checks whether the module is loaded or built into the running kernel. An installed module that needs activation is shown separately. The optional `install_package` field accepts a single distribution package name for local setup guidance.

The host verifies the package and records its approved declarations before checking readiness. A missing required dependency leaves the affected plugin unavailable. An optional dependency allows the plugin to start and use its fallback or disable the feature. The host logs both outcomes using the Logging SDK. The Plugins page can show declarations for packages that could not start. Running the worker tools against the console’s database shares that inventory. Purging the verified package’s data removes its declarations. Signed-worker tools still accept existing package configurations with no driver list. Declaring a driver grants no device access or installation authority.

### Application window placement on KWin

For a Library application on a configured Virtual Screen, the display
engine starts a temporary KWin window watcher before launching the application.
After preparation, an acknowledged compositor barrier arms the watcher immediately
before spawn. A new window arriving before the launch identity is delivered can
be held for at most two seconds and is then checked against that identity.
It watches newly created normal, movable windows until the application session
ends. The window’s process must belong to the launching user. A local game can
match the launch process, a tracked descendant, or a member of its session-owned
process group. The watcher verifies the group leader’s generation, so a child can
still match after its launcher exits and Linux reparents it. For an external launcher, process
ancestry is not used: a numeric Steam ID explicitly saved in the catalog may
match the exact `SteamAppId` or `SteamGameId` in the new window owner's process
environment. Existing windows and launcher windows are not selected by title or
class. Lutris and other detached launchers require a supported trusted identity
before their windows can be placed.

The host binds placement to the pinned capture source and its first verified
frame; for an externally prepared output, it also verifies the current KScreen
mode. KWin moves a matched window to the configured `Virtual-N` output and the
provider checks the same window and output again after a D-Bus round trip. Placement runs
asynchronously; PLAY can begin before the window appears. If the helper cannot
start, the target is unavailable, or no matching move is confirmed within 20
seconds, an SDK warning explains that the app may remain on the compositor-selected
display. The watcher remains active for later game windows and stops when the
session closes. It does not change an external lease, the primary display or
the physical output layout. If KWin keeps a matched window on another output
at the same logical position, the warning identifies the overlap. Arrange the
outputs at distinct positions in KDE Display Configuration to allow placement
without changing which monitors are active.
The helper requires the graphical user's session bus, KWin scripting, Python 3,
`python-dbus`, and the GLib Python bindings; missing dependencies leave the app
running with that warning.
