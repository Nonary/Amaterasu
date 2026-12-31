# Plugin package updates

## Release channels

Under **Plugins → Package updates**, choose Stable or Pre-Release for each
managed plugin independently. Stable reads the signed `latest.json`. Pre-Release
also checks `pre-release.json` and takes the newest eligible version. Publishing
a SemVer preview such as `1.2.0-rc.1` writes the preview index. Switching back
stops preview offers without downgrading an installed version. Application
notifications and the shared core module choice are separate.

**Settings → Host & diagnostics → Amaterasu update channel** controls application notices
from [Amaterasu releases](https://github.com/Nonary/Amaterasu/releases). Set
the update check interval to zero to disable automatic release checks.

## Core modules

In the local management console, open **Plugins → Core module updates**.
Check or update all configured modules or choose one to update or roll back.
The host remembers the automatic mode independently from worker and bundle
updates. With the built-in channels, new profiles start with **Install updates**
on Stable. The first check runs at startup. Saved settings, including **Off**,
are preserved. Custom sources start off. Choose Stable or Pre-Release here or with
`vibeshine-core modules updater channel pre-release`. [Amaterasu-Modules](https://github.com/Nonary/Amaterasu-Modules)
checks main daily. Maintainers manually promote a tested Pre-Release to Stable.
Each channel has separate selections and rollback history. A change applies
when a component next loads. Notify-only and install modes check every four
hours while the service runs. Custom `STREAMING_MODULES` sources override
GitHub channels and retain a six-hour interval.
The browser cannot change feed URLs or signing keys. See the
[shared updater guide](../sdk/modules/README.md#core-module-self-updater)
for provisioning, scheduling and the JSON command interface.

```sh
vibeshine-core modules updater status
vibeshine-core modules updater check
vibeshine-core modules updater update host.management.console
vibeshine-core modules updater policy check
```

Run `vibeshine-core modules list` to see the components supported by this build.
The [Streaming SDK module guide](../sdk/modules/README.md) describes the
publisher pins in `STREAMING_MODULES`, provider builds and rollback. Both the CLI and the console use this store. Worker packages and the
distribution bundle keep their own update settings. For example, to change only the [web console](../sdk/modules/web-console/README.md)
after configuring its trusted publisher, run

```sh
vibeshine-core modules check host.management.console
vibeshine-core modules update host.management.console
vibeshine-core modules status host.management.console
```

Restart the management listener and reload the browser to see the new build.
Use `vibeshine-core modules rollback host.management.console` and restart the listener to undo it.
Keep the original web directory installed. A running listener holds one verified
asset set. Incompatible API changes require a matching host release.

On Linux, the regular `host.input.devices` feed updates the keyboard map. To update
the native input stack, audio, display, encoder and other linked providers
independently, build the modular distribution from the host checkout.

```sh
python3 -B sdk/modules/distribution.py build host . out/host --target-dir target/modular
out/host/vibeshine-core modules list
```

On Windows x64, build the capture provider and the seat pacing add-on into
the Amaterasu release tree. The [Windows packager](../packaging/windows/package.py)
looks for `examples/seat_pacing.dll` beside the host executable.

```powershell
cargo build --release --locked --manifest-path sdk/host-runtime/Cargo.toml --target-dir target -p streaming-host-windows-capture --example windows_capture
cargo build --release --locked --manifest-path sdk/host-runtime/Cargo.toml --target-dir target -p streaming-host-multiuser --example seat_pacing
```

Windows media builds such as MSYS2 UCRT64 can import additional DLLs. For
a self-contained x64 ZIP, stage the five normal FFmpeg and Opus DLLs plus
their dependencies in `runtime`. Include the usual licenses and a reviewed
`runtime/licenses/Runtime-NOTICES.txt` for the extra dependencies. Keep a
separately reviewed `runtime.sha256` file with one line per DLL and one for
`licenses/Runtime-NOTICES.txt`. Use a lowercase SHA-256 digest, two spaces and
the lowercase DLL basename or the exact notice path. Check the licenses
and distribution requirements before approving those files.

```powershell
python packaging/windows/package.py target/release/vibeshine-core.exe runtime host.zip `
  --module-state target/release/vibeshine-module-state.exe `
  --peer-worker target/release/streaming-peer-worker.exe `
  --runtime-lock runtime.sha256 --objdump C:\msys64\ucrt64\bin\objdump.exe
```

Run this on x64 Windows with a trusted GNU objdump. The packager follows
static imports from each executable, DLL and seat add-on. It rejects
unapproved dependencies, unused approvals and mismatched digests. The peer
worker and game helpers must import only API sets and installed System32
dependencies. The host runtime stays outside their search paths. Omitting
both options retains the original five-DLL package list without checking
imports.

Extract the ZIP to a new trusted test folder and launch the packaged worker
tests from an x64 Windows developer shell. The compiler remains on PATH for
the fixture build. The test gives the host and worker only Windows paths.

```powershell
$hostDir = (Resolve-Path .\Amaterasu-Windows-x64).Path
python sdk/scripts/test-plugin-groups.py --system-path --cc gcc `
  --app "amaterasu=$hostDir\vibeshine-core.exe" `
  --adapter "$hostDir\libexec\streaming-peer-worker.exe"
```

This is a portable ZIP check. The [MSI collector](../packaging/windows/setup/README.md)
rejects supplemental DLLs even if listed in the ZIP lock. Use the separately
qualified five-DLL build for the installer. Removing required imports from
the ZIP would prevent the host from launching.

The signed capture, VHF, pointer, keyboard and mouse providers use separate
release IDs. The [managed seat package](../sdk/modules/seat-helpers/README.md)
has its own machine-wide approval and installation requirements.

## Worker and distribution packages

Amaterasu uses the [Streaming-SDK update queue](../sdk/host-plugins/src/queue.rs) and keeps the existing management routes, timer, settings namespace and network broker. The [publisher command](../scripts/publish_plugin_update.py) forwards to the SDK. Other hosts can use the [standalone manager](../sdk/host-plugins/README.md) with their own bundle IDs and storage.

For built-in libraries use `vibeshine-core modules list` and the [SDK module commands](https://github.com/Nonary/Streaming-SDK/tree/main/modules).
For example, on a modular Linux host with a pinned source, run `vibeshine-core modules update host.input.devices` and restart when sessions are idle.
Use a trusted native publisher with `"native": true` for the combined input release. The [migration table](https://github.com/Nonary/Streaming-SDK/tree/main/modules#migration) covers renamed IDs and replacement feeds.
The console controls below apply to registered worker packages.

## Encoding and HDR

The SDK groups FFmpeg, native encoders, PyroWave, NVIDIA TrueHDR and Windows Auto HDR under `host.video.encoder`. Windows builds include both HDR providers. A Windows host first tries native HDR. A game with explicit `rtx_hdr: true` in its application overrides can also use SDR capture with a negotiated 10-bit HDR stream. The encoder defaults to TrueHDR on NVIDIA and Auto HDR on other adapters. Set the host environment variable `STREAMING_HDR_PROVIDER=auto-hdr` to select Auto HDR on NVIDIA. This choice does not enable processing on its own.

Auto HDR uses the local Windows DXGI transform only when its shader and parameter hashes match known versions. While loading or if unavailable, the converter uses neutral SDR-to-PQ. An incompatible capture or encoder can still fall back to ordinary SDR. Linux keeps its existing TrueHDR path. Independent host library delivery currently requires the modular Linux build.

## Worker packages

Open **Plugins → Package updates**. If there are no sources, expand **Set up updates** for an example you can adapt on the host. Once a source is connected, choose **Check for updates** to compare the installed and published versions.

- **Download only** saves one verified package for later. **Download all** prepares all available updates without installing them or changing the automatic schedule. Choose **Install** or **Install all** when ready.
- **Update** downloads and installs one package. **Update all** installs every available package, reusing verified downloads. If everything is downloaded, choose **Install all**.
- Failed packages appear first. Use **Retry check** or **Retry download** on the affected row. The host continues updating other packages independently.
- Expand **Built-in plugins** to see which settings belong to the host bundle. Use **Jump to settings** to move directly to a plugin without losing drafts.

The number next to **Plugins** counts available packages, including verified downloads awaiting installation. Once that count reaches zero, a warning or restart icon indicates any remaining action. The mobile navigation button shows a dot when there is news on another page.

**Automatic updates** saves a host-wide choice in the State SDK. The host runs it even with the browser closed.

| Mode | Scheduled action |
| --- | --- |
| Off (default) | Manual actions only |
| Notify only | Check and show available versions in the console |
| Download only | Check and cache verified updates |
| Download and install | Check, download and install verified updates |

The first scheduled check is due two minutes after startup or a policy change. The host checks on its next one-minute service tick. Later checks are due six hours after a check finishes. Manual downloads and installs use the offer already checked. A failed scheduled check never installs a previously cached file. A verified download can still be installed manually while offline.

Installation changes which artifact a subsequent launch selects. It never forces a restart or replaces a running worker. New capture instances can pick up an installed observer. Restart the **host process** when convenient to load the complete selection. Restarting only the console listeners leaves the process and its providers in place.

## Configure sources on the host

The operator configures the repository, original version, local directory and publisher key. The browser cannot supply or change these. Use a private, writable directory under the service account's control, separate from the repository. The original files and configuration stay in place. Key and storage paths resolve relative to the configuration file. A repository is an absolute local directory or a public HTTPS origin with an optional path prefix. Serve static files on port 443 with a content length and no redirects or transfer encoding.

### Built-in plugins

The distribution can update [keyboard mapping and the Linux FFmpeg encoder](https://github.com/Nonary/Streaming-SDK/tree/main/modules) individually through the module CLI. The bundle below replaces the host executable and its linked defaults together. Set `VIBESHINE_BUNDLE_UPDATES` in the service environment to the path of a JSON file like this one.

```json
{
  "pinned_key": "distribution.pub.pem",
  "updates": {
    "version": "3.0.0",
    "repository": "https://updates.example.org/v3",
    "directory": "installed-packages"
  }
}
```

Use the version of the **original** service executable. Pin the distribution's trusted Ed25519 public key independently. This key authorizes native code with the full privileges of the host. Reserve it for the distribution. The signed bundle contains the host executable with its linked plugins. Keep compatible web assets, shared libraries, platform drivers and privileged services separately provisioned.

Keep launching the original service command. On startup it verifies the selected executable again and starts it with the original arguments. If verification or process launch fails, the original binary continues. A failure after the new process takes control requires operator recovery. To return to the original distribution, unset `VIBESHINE_BUNDLE_UPDATES` and restart the service.

### Signed workers

On Linux, add `updates` to the existing [worker package](module-state.md#sign-and-run-a-native-worker) object. Keep its publisher pin, executable, signature, grants and interface declarations. A provider or layer places this object under `package`. A capture observer uses it directly inside `hooks`.

```json
{
  "id": "example.observer",
  "pinned_key": "observer.pub.pem",
  "signature": "observer.sig",
  "executable": "observer.worker",
  "updates": {
    "version": "1.9.0",
    "repository": "/srv/vibeshine/releases",
    "directory": "installed-packages"
  }
}
```

The console discovers providers and layers in `STREAMING_CLIENT_PROTOCOL`, `STREAMING_CLIENT_EXTENSIONS`, and `VIBESHINE_SESSION_HOOKS`, plus observers in `VIBESHINE_CAPTURE_HOOKS`. Restart the host after editing those files. Identical registrations share one update. Conflicting deployments of the same ID need distinct IDs to be managed independently. A package without an update source remains available to the original loader. A worker without a settings form can still receive updates.

The worker's existing pinned key verifies both the release and the worker signature. Loading retains sandboxing, interface checks, configured driver requirements, grants and private state.

The first [v2 or v3 permission review or launch](module-state.md#approve-a-signed-worker) records the deployment. Automatic and manual installs check every registered scope against the selected signed release, or the verified configured original on first update. Downloading alone cannot issue a grant. At install the host rechecks the signatures, bytes and permissions. A compatible update keeps the approved subset and leaves new optional operations off. **Plugins → Permissions** shows file read requests even for successfully installed updates. A v3 update of a v2 plugin that lacked state or settings requires approval for the missing private access. [Permission changes on update](module-state.md#what-happens-on-update)

Additional required access leaves the release staged and the current version selected. Review the new access under **Plugins → Permissions** and retry installation, or wait for the next automatic install. A missing deployment, unsupported role or revoked grant also holds installation. Each launch checks the selected package and its exact deployment again.

The updater saves the previous signed pointer and keeps its image for a reviewed install. `previous.json` is `null` if the configured original was previously selected. An invalid release can only fall back to an independently verified and authorized original. Removing the `updates` entry cannot restore access to a legacy worker after v2 or v3 approval. Preserve a compatible approved version and its grants for rollback.

## Publish a release

Run the [publisher](../scripts/publish_plugin_update.py) on the publisher machine with Python 3 and OpenSSL 3. Use distinct SemVer versions such as `1.2.0` or `1.3.0-rc.1`, without build metadata. The target is the Rust host OS and architecture, for example `linux-x86_64` or `windows-x86_64`. Sign a worker after packaging any driver manifest.

```sh
python3 scripts/publish_plugin_update.py releases example.observer linux-x86_64 1.10.0 observer.worker observer.key
python3 scripts/publish_plugin_update.py releases vibeshine-core linux-x86_64 3.0.1 target/release/vibeshine-core distribution.key
```

Publish only the contents of `releases/`. Keep signing keys outside that directory. For each module and target, publish the SHA-256-named `.bin` file first. Then publish `latest.json` for Stable or `pre-release.json` for a preview. Leave the other channel intact. The release signature covers the v1 domain, module, platform, version, digest and worker signature. Packages must be newer than both the original version and the installed selection. Workers are limited to 128 MiB and the distribution to 256 MiB. The host checks the saved bytes before atomically selecting a new version. Publish compatible packages together and test them before distribution. The manager installs independently and does not perform an interface smoke test or a coordinated migration across packages.

## Administrator API

Use the authenticated browser session and [CSRF header](web-console.md#api). The optional `settingsId` identifies the exact publisher and worker in the settings catalog. Use the package `id` for update requests. The host never returns local paths or publisher keys.

| Request | Behavior |
| --- | --- |
| `GET /api/plugins/updates` | Read package status and automatic policy |
| `PUT /api/plugins/updates` | Save `{"revision":0,"mode":"download"}` using the displayed revision. Modes are `off`, `check`, `download`, and `install`. |
| `POST /api/plugins/updates` | Start `{"action":"check"}`, `{"action":"download"}`, or `{"action":"install"}`. Include `"id":"example.observer"` to select one package. |
| `GET /api/metadata` | Read the available count in `pluginUpdates` and the flags `pluginUpdateIssue` and `pluginRestartRequired`. |

A successful start acknowledges queueing. Poll status until `busy` is null and inspect the individual results. While the job runs, `processing` names the package and `progress` reports its one-based `position`, the job's `total` package count and the current `phase`. During an HTTPS download, `received` and `size` count bytes for that file once the host accepts its content length. A complete transfer still requires verification.

A competing operation, stale policy revision or empty install request returns HTTP 409. The console reloads status after an unconfirmed change. It never resends that change automatically.
