# Plugin package updates

## Release channels

Under **Plugins → Package updates**, choose Stable or Pre-Release for each
managed plugin independently. Stable reads the signed `latest.json`. Pre-Release
also checks `pre-release.json` and takes the newest eligible version. Publishing
a SemVer preview such as `1.2.0-rc.1` writes the preview index. Switching back
stops preview offers without downgrading an installed version. Application
notifications and the shared core module choice are separate.

On Windows, [evergreen setup](../packaging/windows/setup/README.md#evergreen-setup) uses the built-in SDK channel under **Plugins → Core module updates**. The desktop launcher applies the initial choice through the SDK on first launch. It synchronizes later console changes with an enabled installer helper on clean exit or the next launch. **Off** for automatic installer upgrades stays off. Custom module sources and the single signed host feed keep their own source selection.

**Settings → Host & diagnostics → Application notification channel** controls application notices
from [Amaterasu releases](https://github.com/Nonary/Amaterasu/releases). Set
the update check interval to zero to disable automatic release checks.

## Core modules

On Linux hosts using Virtual Screen, apply the matching [display package](linux-vkms.md#install-the-capture-broker) before activating a native update. The unprivileged module updater cannot replace system services. Console-only and policy-only updates leave the display package unchanged.

On a signed Windows or Linux x64 installation, open **Plugins → Core module updates**. The **Amaterasu host** row covers the signed host release. Expand the change list to see its modules. After installation, Amaterasu loads each change when it is safe.

- The web console and pairing policy can change live when the signed release leaves all native modules unchanged. Refresh the browser to use the new console.
- New devices and captures pick up their selected providers when they open. Open devices keep the versions they started with. Keyboard maps and Windows seat helpers switch when the host is idle.
- A release that replaces native host code requires a new process. Amaterasu waits for pending launches, active streams, paused games and session cleanup to finish, then restarts automatically. A paused game keeps the update waiting until that session ends.

The launcher checks the new release before accepting it. If the data is invalid or a new host fails its startup trial, the last working release remains selected. **Roll back** cancels a pending update or restores the previous authorized release using the same activation rules. A failure after a successful startup trial may require manual rollback.

The same controls are available from the installation directory. Run them as the service user on Linux or from an elevated prompt on Windows. Use `./vibeshine-core` or `.\vibeshine-core.exe` if the command is outside PATH.

```sh
vibeshine-core modules list
vibeshine-core modules status
vibeshine-core modules check
vibeshine-core modules update
vibeshine-core modules rollback
```

Run rollback only to undo a change. Append a signed ID such as `host.ui` to **check**, **update** or **rollback** to require a change to exactly that module. The verifier rejects a larger change. Use the full operation for coordinated releases. A rollback keeps the sequence floor, so a withdrawn release cannot reinstall itself. Reload the browser after a console update.

### Host release source

The administrator can set `AMATERASU_RELEASE_FEED` to an absolute directory or an HTTPS directory containing `release.json` and `objects/<sha256>`. Set it in the service environment for the console and scheduled checks. The browser cannot specify a URL, path or key. New x64 packages check the official [Linux](https://github.com/Nonary/Amaterasu-Modules/releases/tag/host-v1-linux-x64) or [Windows](https://github.com/Nonary/Amaterasu-Modules/releases/tag/host-v1-windows-x64) host feed automatically. An explicit source takes priority. An adjacent `updates` directory or a configured release provider retains local control. Remove an obsolete local override to resume public checks. A saved Off setting stays off.

The installed verifier authenticates the complete offer before an HTTPS update fetches any changed objects. Staging checks their sizes and hashes. Deploy the [producer's output](frozen-shell.md#deliver-an-update-or-a-fresh-installation) for your platform. Never overwrite the bootstrap, root or installation seed to apply a module change.

### Independent SDK sources

The SDK also manages the keyboard map and pointer on Linux and Windows, plus desktop input, controller output and capture on Windows. The GNU and MSVC providers have separate targets. Choose Stable or Pre-Release for these sources. A channel change preserves the automatic mode and its own rollback history. [Amaterasu-Modules](https://github.com/Nonary/Amaterasu-Modules) checks for changes daily and maintainers promote tested builds to Stable. The host release uses its own publisher and source.

```sh
vibeshine-core modules updater status
vibeshine-core modules updater check
vibeshine-core modules updater update host.input.pointer
vibeshine-core modules updater check amaterasu.host
vibeshine-core modules updater policy check
```

The **updater** commands and the console cover both inventories. Built-in channels default to Install on new profiles and check at startup, then every four hours. A saved Off setting stays off. A custom `STREAMING_MODULES` file overrides the built-in SDK channels, starts off and uses a six-hour interval. Both the signed host and SDK respect the scheduled action. Worker packages and application notices remain separate.

The console reports how many custom sources match no usable module. Compare `modules updater status` with the [SDK migration table](../sdk/modules/README.md#migration). Reissue compatible signed manifests for the installed ID, contract and target. Renaming configuration keys alone leaves the signatures bound to the old metadata. Preserve the approved public keys and use a version above prior selections. See the [SDK updater guide](../sdk/modules/README.md#core-module-self-updater).

### Packaging Windows helpers

The [Windows packager](../packaging/windows/package.py) takes a verified package and a separate helper build directory. The signed selection includes media libraries. For additional portable helper DLLs, supply `--runtime-lock` and `--objdump` together on native Windows. The lock lists lowercase SHA-256, two spaces and a DLL basename per line, plus `licenses/Runtime-NOTICES.txt`. The MSI collector accepts only the reviewed helper list. The [release guide](frozen-shell.md) covers building and staging.

If a newly selected native input, capture or independent FFmpeg library cannot be verified or loaded, the SDK tries the last successfully loaded build, then the bundled provider. A busy device or an unsupported stream does not trigger a rollback.

The signed capture, VHF, pointer, keyboard and mouse providers use separate
release IDs. The [managed seat package](../sdk/modules/seat-helpers/README.md)
has its own machine-wide approval and installation requirements.

## Worker and distribution packages

Amaterasu uses the [Streaming-SDK update queue](../sdk/host-plugins/src/queue.rs) and keeps the existing management routes, timer, settings namespace and network broker. The [publisher command](../scripts/publish_plugin_update.py) forwards to the SDK. Other hosts can use the [standalone manager](../sdk/host-plugins/README.md) with their own bundle IDs and storage.

Older modular Linux bundles have a different native contract for `host.input.devices`. They use the SDK [distribution builder](../sdk/modules/distribution.py) and need a trusted native publisher for the combined input library. A signed host uses `host.input-devices` for the library and `host.input.devices` for keyboard data.
The console controls below apply to registered worker packages.

## Encoding and HDR

The SDK groups FFmpeg, native encoders, PyroWave, NVIDIA TrueHDR and Windows Auto HDR under `host.video.encoder`. Windows builds include both HDR providers. A Windows host first tries native HDR. A game with explicit `rtx_hdr: true` in its application overrides can also use SDR capture with a negotiated 10-bit HDR stream. The encoder defaults to TrueHDR on NVIDIA and Auto HDR on other adapters. Set the host environment variable `STREAMING_HDR_PROVIDER=auto-hdr` to select Auto HDR on NVIDIA. This choice does not enable processing on its own.

Auto HDR uses the local Windows DXGI transform only when its shader and parameter hashes match known versions. While loading or if unavailable, the converter uses neutral SDR-to-PQ. An incompatible capture or encoder can still fall back to ordinary SDR. Linux keeps its existing TrueHDR path. Use the signed host selection for native encoder library updates on Windows and Linux.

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

Installation leaves running workers in place. A capture-only observer loads on the next capture. When a package is also registered as a process-wide session or encoder provider, signed installations restart automatically after all sessions end. On legacy linked installations restart the host manually when idle.

If an installed worker fails verification, the SDK can use the previous signed worker only with its own permission declaration and approvals. It keeps the newer version as the minimum for future downloads. A revoked approval stays revoked.

## Configure sources on the host

The operator configures the repository, original version, local directory and publisher key. The browser cannot supply or change these. Use a private, writable directory under the service account's control, separate from the repository. The original files and configuration stay in place. Key and storage paths resolve relative to the configuration file. A repository is an absolute local directory or a public HTTPS origin with an optional path prefix. Serve static files on port 443 with a content length and no redirects or transfer encoding.

### Legacy linked distributions

The following executable replacement configuration applies only to older linked builds. The verified entry always loads its signed selection. Use [host releases](#host-release-source) for a frozen installation.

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
