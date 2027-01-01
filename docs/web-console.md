# Core web console and API

Core serves the Amaterasu console on its own HTTPS listener. The Vue client retains the API integration from the Vibeshine v2 port (`d41ddb3d7b2804439aa5fd4e5e3e6c20b7bfb59c`). Its login, navigation, overview, settings and painted controls adapt the sibling Amaterasu frontend at `4d6069f3`, including the local artwork and styling changes. The [artwork and font](../web/public/amaterasu/) are served locally. [Kaushan Script license](../web/public/amaterasu/Kaushan-Script-OFL.txt)

Overview, Library, the application editor, Devices, Pair, Browser Stream, Stats, Integrations, API Tokens, Logs, Settings and Maintenance use the same authenticated core API. The imported frontend's license is in [web/LICENSE](../web/LICENSE).

Use **Plugins → Package updates** to check versions, download updates for later, install them individually or together, and [configure automatic updates and signed repositories](package-updates.md).

## Launch

The packaged console comes from the signed host release. See [Core modules](package-updates.md#core-modules) to update it without rebuilding the host. For linked development builds, build the assets from the repository root and rebuild after UI changes.

```sh
npm ci --prefix web
npm run build --prefix web
cargo build --locked -p vibeshine-host -p vibeshine-module-state --bins
```

On Linux, start the [protected-state broker](module-state.md#protected-records) for the operating-system account that will run core. On Windows, run core as an elevated administrator in the presenting user session for desktop streaming. The account verifier and host TLS key live in protected storage. The ordinary State SDK database holds settings and paired device certificates. Reuse both stores on subsequent launches.

```sh
mkdir -p ~/.local/state/vibeshine
cargo run --locked -p vibeshine-host -- serve ~/.local/state/vibeshine/core.sqlite
```

Open **https://127.0.0.1:47990/**. On first use, the browser prompts you to trust the host's self-signed certificate. Create the administrator account in the console. Use those credentials on subsequent visits. The administrator and remembered logins survive a core restart.

Set a preferred base port on first launch if you want a specific range.

```sh
cargo run --locked -p vibeshine-host -- serve ~/.local/state/vibeshine/core.sqlite --init-port 48989
```

That example prefers **https://127.0.0.1:48990/** for the console. When a required socket is already in use, Core tries up to 32 base ports and prints the bound console and Moonlight addresses. If streaming ports prevent it from finding a complete group, Core uses an available group for pairing and the console. The saved preference is used again on the next launch. Moonlight HTTP uses the selected base port, Moonlight HTTPS uses five below it, and the console uses one above it. On Linux and Windows x64, RTSP uses TCP base + 21 and media uses UDP base + 9 through + 11.

To pair a LAN device, append its IPv4 address to the command. On Linux and Windows x64, LAN-enabled Core publishes **Amaterasu** over mDNS so Moonlight can find the selected HTTP port. You can also add the host manually with its IPv4 address and HTTP port. Core grants Moonlight access to the specified device IPs and loopback. The management listener stays on loopback. Choose **Devices → Pair a device**, match the request to its address and submit the four digits displayed by Moonlight. The Devices page lists trusted certificates and can revoke an individual pairing.

### Desktop tray and notifications

**Settings → Host & diagnostics → Enable system tray** applies when the host
starts or restarts. The default desktop builds include the SDK's `desktop-shell`
provider. Click the icon to open the actual local console port. Right-click for
pairing, application management, a signed module update check, notification
mute, restart and quit. Restart and quit require reopening the menu and
confirming within ten seconds. A supervised host omits Quit. **Exit tray only**
removes the icon and notifications without stopping streams until the next
host start or restart.

The icon shows Ready, Streaming or Paused (an application is retained).
Pending pairing, session changes and available module updates can generate
notices. Where inline replies are supported, you can suggest a **device name**
in a pairing notification. Never enter a PIN there. Review the requesting
address, name and PIN in the signed-in console before approving. A desktop
without reply fields can use **Open pairing** or the tray menu instead.

Use the signed-in Windows desktop, a Linux session with a user D-Bus and
StatusNotifierItem support (for example Plasma), or the macOS app bundle with
notification permission. Display and available actions depend on OS settings.
No tray is needed for streaming. The sign-in screen, discovery-only service
and headless Linux launches do not show an icon.

### Approve Tsuki from a phone

Set up the administrator account locally first. Windows Setup enables private network access by default. The installed Linux user service uses `--lan`. For a manual launch with automatic LAN access, run the following command.

```sh
cargo run --locked -p vibeshine-host -- serve ~/.local/state/vibeshine/core.sqlite --lan
```

Any phone on the same directly connected private IPv4 subnet can open the HTTPS pairing page. You do not need to enter the phone’s address. A manual list of streaming clients in place of `--lan` restricts streaming to those clients and phone access to their local subnets. A manual launch without either option stays local. The full management console always stays on loopback.

Enable pairing and LAN WebUI access. The phone uses TCP base + 2 (normally 47991, or 48991 with the Linux unit’s preferred port). Windows Setup allows the installed core’s TCP and UDP ports from the local subnet on private profiles. The Linux unit controls application access and leaves system firewall policy to the distribution. Use the PIN form on the PC if the port is unavailable or Wi-Fi client isolation prevents the phone connecting.

1. Start pairing on Tsuki. Scan the QR beside the PIN directly from that screen. Keep the code private. It expires after at most two minutes.
2. Check the host address. For a self-signed certificate, compare the SHA-256 fingerprint with **Devices → Pair a device → Verify phone pairing** in the local console before entering credentials. If you cannot verify the certificate, use the local PIN form.
3. Sign in if prompted. A valid session goes straight to review. Check the PC and Tsuki address, enter a client name and choose **Approve pairing**, or choose **Deny**. Wait for Tsuki to confirm completion.

Linked development builds look for `web/dist` in the checkout and accept `STREAMING_WEB_DIR`. Signed hosts use the authenticated console bytes. The original positional pairing command remains available for terminal PIN approval.

For service-free operation and optional supervised startup, see
[Host startup and sign-in support](host-service.md).

## Persistent Linux service

Virtual Screen capture requires the Vibeshine DRM driver on Linux. Follow the driver and capture broker setup for a fresh installation, or use the existing compatible display pool. `vibeshine-core drivers check` reports the required driver's status independently of the console. [Virtual Screen setup](linux-vkms.md)

After saving the source on **Plugins → Virtual Screen capture**, use **Check capture** while the graphical session is presenting. The console shows the first fresh frame's metadata. An administrator can set `VIBESHINE_CAPTURE_HOOKS` in the core service environment to an operator-owned signed observer configuration for these checks. [Capture observers](plugin-interfaces.md)

The supplied system unit runs the protected State SDK broker for the numeric UID of the administrator. With lingering enabled for the host account, the user unit runs core at boot before login, stores its ordinary SQLite database in the systemd user state directory (normally `~/.local/state/vibeshine2/core.sqlite`), and serves the UI at **https://127.0.0.1:48990/**. The broker stores the host identity, administrator password verifier, remembered sessions and scoped API token records in `/var/lib/vibeshine-protected/protected.sqlite`. Back up both databases together and protect the broker backup like a private key.

For a fresh install, unpack the [staged Linux package](frozen-shell.md#deliver-an-update-or-a-fresh-installation) into an empty directory and set `DESTDIR` to that directory. Review the files before installing. On an upgrade, keep the existing account, database, protected-state broker and service settings. Check user service overrides for old executable paths and obsolete `STREAMING_MODULES` pins. Back up the old installation, stop it when idle and use the same database path. For signed module updates, follow the [update guide](package-updates.md#core-modules).

```sh
# For new Virtual Screen hosts, provision the pool and set pool to shared or standalone.
# Upgrades automatically use the installed profile.
if [ -f /etc/systemd/system/vibeshine2-virtual-capture.socket ] || [ -f /etc/systemd/system/vibeshine2-core-control.socket ]; then
    sudo python3 -I "$DESTDIR/virtual-screen/install-virtual-screen.py" "$(id -u)" || exit 1
elif [ -n "${pool:-}" ]; then
    sudo python3 -I "$DESTDIR/virtual-screen/install-virtual-screen.py" "$(id -u)" --pool "$pool" || exit 1
fi
sudo cp -R "$DESTDIR/usr/local/." /usr/local/
sudo cp -R "$DESTDIR/etc/systemd/." /etc/systemd/
sudo chgrp "$(id -gn)" /usr/local/libexec/vibeshine2/streaming-host-launch
sudo chmod 0750 /usr/local/libexec/vibeshine2/streaming-host-launch
sudo setcap cap_sys_nice=p /usr/local/libexec/vibeshine2/streaming-host-launch
sudo loginctl enable-linger "$(id -un)"
sudo systemctl daemon-reload
sudo systemctl enable --now "vibeshine2-state@$(id -u).service"
systemctl --user daemon-reload
systemctl --user enable vibeshine2-display-session.service
# When installing into an already-running Plasma Wayland desktop:
if systemctl --user is-active --quiet plasma-workspace-wayland.target; then
    systemctl --user start vibeshine2-display-session.service
fi
systemctl --user enable --now vibeshine2-core.service
```

The core and pairing listeners do not depend on a graphical login. The Plasma Wayland session publishes its own socket in a private runtime directory; new display attempts pick it up without restarting the core. Logout retires the session endpoint, not the core. This does not grant access to another user's display or to the display-manager greeter. Enabling lingering starts this account's enabled user services at boot, including Amaterasu.

Use `systemctl --user restart vibeshine2-core` to restart the installed host and `journalctl --user -u vibeshine2-core` for service diagnostics.

### Streaming priority

`streaming-host-launch` starts core with `CAP_SYS_NICE`, which lets it schedule its capture, encoding, audio and sending threads first. Core keeps the capability on an internal thread. Plugins, games and other programs that core starts do not receive it.

The capability belongs to the installed launcher file, so run `setcap` again after replacing that file. Replacing `vibeshine-core` does not need it. Anyone who can run the launcher can start a program with this capability, so keep it executable only by the streaming account's group. If you override `ExecStart` in a drop-in, start core through the launcher there too, and leave `NoNewPrivileges` unset in the unit. The launcher sets it before it starts core. The system's dynamic linker removes `LD_*` variables and `TMPDIR` from the environment when it starts the launcher.

The service journal says at startup whether high priority can be requested. Without the capability, streaming continues at normal priority.

PyroWave deliberately stays on a normal-priority GPU queue. On an RTX 4090 with driver 620.85.02, high priority did not lower encode latency beside a game, realtime priority raised it, and a test that opened such queues repeatedly left the GPU needing a reset.

## Plugin logs

Open **Logs** in the console to inspect plugin diagnostics. Core writes records asynchronously to a directory next to its ordinary database, using the database name with a `.logs` extension. Records are split into segments of up to 5 MiB, with up to 50 MiB retained across segments. The oldest segments are removed as new records need space. The writer limits throughput to 4 KiB per second with a 32 KiB burst, and drops excess records when its bounded queue fills. It batches and syncs about once per second. Records held in memory or not yet synced may be lost if power fails or the host crashes. On restart, an incomplete final record is discarded. Disk errors use a bounded memory fallback and retry, so a partial write or failed sync can result in duplicate records when storage recovers.

Filter by minimum severity, plugin, time range, or text. The view refreshes every five seconds while active and can be paused. It displays up to 2,000 matching records. Export either the filtered records or all retained records as JSON Lines.

## Sync a Steam library

Open **Integrations → Steam**, enable the integration, and choose all installed games or a recent-games limit and age. Select **Rescan** to import immediately. Enabling automatic sync runs the same reconciliation at startup and every minute. The result reports how many entries were added, updated and removed. The games and their covers appear in **Library** and in the paired Moonlight app list on a Linux or Windows x64 streaming host.

Core looks for Steam under the current user's installation and follows the libraries in `steamapps/libraryfolders.vdf`. The Steam provider reads manifests, installed directories, local play history and available app-type metadata. On Linux it checks native, Flatpak and Snap locations for an ordinary user session. A machine service can supply trusted roots through the native embedding API. A recent-games sync uses entries with a known play time. The tool filter uses app metadata and known runtime IDs and names.

If a drive is offline or a source cannot be read completely, sync imports verified games and keeps previously synced entries. A missing, unreadable or empty primary library index also makes the scan partial. Reconnecting the drive or restoring its index allows the next complete scan to apply removal policy. A renamed provider game keeps its existing Library UUID and Moonlight ID. Saving an auto-imported Steam entry in the editor makes it manually managed. It retains its settings and stays in the Library when it drops out of the recent-games window. The editor reports a conflict if another save has changed the same entry. A manually linked Steam game can receive a missing cover while keeping its manual settings.

The provider looks for custom grid images and Steam's portrait cache. A user-selected grid keeps priority at any resolution. The built-in host can request a larger portrait from the fixed Steam CDN when automatic artwork is missing or low resolution. The console and paired Moonlight clients receive PNGs. If the download fails, a usable local cover remains available. The console uses its default cover when no usable image is available.

## Remote sessions

**Devices → Arrange client displays** reports the managed screen limit, current use and each paired device’s starting, streaming, retained and stopping screens. A display shared by a game and its first Remote Monitor uses one slot. The console keeps unsaved placement edits across status updates. Saved placement previews do not reposition active screens.

In **Library**, hide or restore **Remote Input** and **Remote Monitor** for paired Moonlight clients. Choose **Add application → Remote Monitor profile** to name a private screen and override audio or disconnect behavior. Each setting can inherit the host policy. The editor links to the screen limit and other [Remote Monitor settings](remote-sessions.md) in **Settings → Display**.

## Apollo clients

Use **Plugins → Apollo Backwards Compatibility** to choose activation, configure shortcuts and enable legacy control IDs. **Pair** creates a one-time invitation. **Devices** controls access and connection commands. **Library** stores per-application display, controller and transition settings, changes the client list order and can start or close a game on the host. See [Apollo compatibility](apollo-compatibility.md) for setup and provider requirements.

## API

The browser and API share the console origin. Fetch a CSRF token before a mutation and pass it in the `X-CSRF-Token` header. Use JSON request bodies. After login, retain the Secure, HttpOnly session cookie and fetch a fresh token. “Stay signed in” uses the configured remembered-session lifetime (seven days by default). Ordinary sessions use the configured session lifetime (one day by default) and expire on browser close or core restart.

| Request | Result or JSON body |
| --- | --- |
| GET /api/auth/status | Account setup and session status |
| GET /api/csrf-token | Current `csrf_token` |
| POST /api/password | First-use account creation with `newUsername`, `newPassword`, `confirmNewPassword` |
| POST /api/auth/login | `username`, `password`, optional `remember_me` |
| POST /api/auth/logout | Invalidate this session |
| GET /api/metadata | Running version, platform, architecture, host name and paired device count |
| GET /api/clients/list | Paired certificate subjects and identifiers in `named_certs` |
| POST /api/clients/unpair | Revoke the device identified by `uuid` |
| GET /api/pairing/pending | Outstanding approval tickets and requesting IPs |
| GET /api/drivers | Installed plugin driver requirements, host observations and setup guidance |
| POST /api/capture/check | On Linux, pass `{"revision":n}` to acquire a fresh frame on that saved Virtual Screen connector and return its metadata |
| GET /api/plugins/settings | Registered plugin layouts, committed values and revisions |
| PUT /api/plugins/settings/{id} | Save changed fields for one plugin using `{"revision":n,"values":{...}}` |
| GET /api/plugins/updates | Read [package versions, progress and automatic updates](package-updates.md#administrator-api) |
| PUT /api/plugins/updates | Save the host's automatic update mode using the displayed revision |
| POST /api/plugins/updates | Check, download or install updates for one or all eligible packages |
| POST /api/pin | Numeric `ticket` and four-digit string `pin` |
| GET /api/config | Committed values, numeric `revision`, and `restartRequired` |
| PATCH /api/config | Merge supplied setting values |
| POST /api/config | Replace configuration, resetting omitted settings to defaults |

The configuration editor sends the revision it displayed, for example `If-Match: "3"`. A stale edit returns HTTP 409. An unknown key or invalid value returns HTTP 400 and leaves the complete prior record intact. Null and empty-string values reset individual settings. A successful update returns the committed revision and the `appliedNow`, `deferred` and `restartRequired` flags. Existing settings pages refresh when another editor saves, preserving an unsaved draft.

| Setting | Default | When it takes effect |
| --- | --- | --- |
| `sunshine_name` | Amaterasu | Next `/serverinfo` request and within a minute for mDNS. Saved defaults `Vibeshine` and `Vibeshine 3.0` are read as `Amaterasu`. Other names are preserved. |
| `pairing_timeout_seconds` | 120 | Next pairing exchange. Existing tickets keep their deadline. Valid range 15–600. |
| `port` | 47989 | Next service launch. Valid range 1029–65534. |

The [SDK settings catalog](../sdk/host-runtime/crates/core/src/settings-catalog.json) defines settings derived from the ported editor schema and integration policies. The [catalog generator](../web/scripts/core-settings.mjs) writes the validation rules into the SDK submodule. Edit any supported setting through the same versioned API. The core discovery and pairing handlers read settings as requests arrive. Browser-session lifetimes apply at login. Steam and Lutris can discover installed games, sync entries into the SDK library and reconcile enabled automatic imports every minute. Desired media, encoder and platform preferences are retained for their providers. On Linux and Windows x64, paired Moonlight clients can launch Desktop or select a configured Library game by its stable numeric ID. The host resolves that ID against the locally saved Library entry and runs its command under the Core service account. A WebRTC media session or a Windows-specific maintenance operation requires a corresponding installed runtime provider.

| API area | Operations |
| --- | --- |
| `/api/apps`, `/api/apps/:id`, `/api/apps/:id/cover` | List, create, edit and remove library entries and retrieve artwork |
| `/api/apps/launch`, `/api/apps/close`, `/api/apps/reorder`, `/api/apps/delete` | Start a saved app by UUID, close the current app, set the client order and remove an entry |
| `/api/otp`, `/api/clients/disconnect` | Issue a short-lived pairing invitation and disconnect one paired device |
| `/api/clients/update`, `/api/clients/display-layout` | Save device settings and desired display placements |
| `/api/token/routes`, `/api/tokens`, `/api/token`, `/api/token/:hash` | Discover grants, list, mint and revoke scoped bearer tokens |
| `/api/auth/sessions`, `/api/auth/sessions/:id` | Inspect active logins and revoke a session |
| `/api/host/stats`, `/api/host/info`, `/api/logs` | Read measurements, inventory and plugin logs |
| `/api/steam/*`, `/api/lutris/*` | Read local provider inventory, change policy through config and sync games |
| `/api/service/startup`, `/api/restart` | Inspect or change user autostart and restart listeners on the saved ports |

Core uses the SDK's `state::config::ConfigRecord<T>` with the `json` feature. A change compares against the previous durable record and commits the value and revision together using `StateStore::apply`. Call `subscribe()` before reading the initial snapshot to receive coalesced notifications for changes through a shared record. `snapshot()` also sees committed edits through other handles.

## Windows desktop streaming

Open **Plugins → Drivers** or run `vibeshine-core.exe drivers check` under
the host account. These read-only checks query the installed Sunshine
virtual display interface and the Vibeshine VHF gamepad driver. They do
not install drivers, create controllers or change the desktop. Both drivers
are optional for streaming a physical monitor with a keyboard and mouse.
Results can be cached for five seconds. The host verifies the selected
device again when the stream needs it.

Run the host in the presenting Windows user session. The desktop provider tries Windows Graphics Capture and Desktop Duplication on
one pinned monitor. GDI provides a CPU fallback with scaling. Select a physical
output from the console or use its GDI name, such as `\\.\DISPLAY1`. An explicit
virtual-display request uses the installed Sunshine driver and requires a
verified virtual monitor. The host creates temporary owned outputs or borrows
an explicitly selected permanent Sunshine monitor. It keeps other monitors
in their current topology. A paused application can retain its virtual output.

In RDP, **Plugins → Drivers** checks the Sunshine Remote Display Driver in
the current Windows session. Its sign-in monitor supports per-stream refresh,
resolution, rotation, scale and HDR through protocol 3.10 and the matching
display service. Normal Microsoft RDP desktops use Windows display settings.
The packaged multiseat guide covers prerequisites and the live HDR check.

Sunshine 1.6.3 restricts its protocol 3.7 control interface to service
accounts. For temporary virtual displays, run
`.\Install-DisplayService.ps1` from an elevated Windows PowerShell in the
extracted Windows package. The **AmaterasuDisplay** service starts automatically
and accepts only local administrators and SYSTEM. Each connection uses its own
driver handle. Only the creating connection can renew or remove its display.
Desktop activation and capture stay in the presenting user session.

Run `.\vibeshine-core.exe drivers check` as administrator to confirm that the
driver answers version and inventory queries. An explicit virtual request still
needs a verified lease and monitor. Automatic selection can use a physical
output when virtual capture is unavailable. To uninstall, stop virtual streams
and run `.\Install-DisplayService.ps1 -Remove`. This leaves the Sunshine driver
and permanent display settings intact.

**Input** controls which devices are available on new connections. The
host applies the keyboard, mouse and native pen/touch switches alongside
the paired device's live permissions. Standard Moonlight absolute mouse
coordinates map to the captured monitor, including monitors left of or
above the primary screen. Screen touch and pen use the client extension
and their own grants.

With **Enable Gamepad Input** on, select **Automatic** or a VHF controller
model under **Emulated Gamepad Type**. The driver check lists compatible
models and total slots. Automatic selection uses the client's controller
type, haptics and enabled motion or touchpad hints. Before the first
report, a PlayStation slot in the launch bitmap selects DualShock 4.
Other slots start as Xbox Series. An explicit application preference
overrides the host selection on compatible clients. A missing driver
leaves keyboard and mouse input available. Older settings for Xbox 360,
USB/IP DualSense or Steam Controller use a supported replacement with a
warning. The VHF provider does not deliver waveform haptics.

On a primary connection with controller permission, **Force gamepad #1
always connected** (`gcpersist=1`) attaches player one before launch.
Pausing or disconnecting that controller releases held input while keeping
its identity. The other controllers disconnect on pause. Resuming reuses
player one unless the client turns retention off. Quit releases it.

Windows advertises HEVC and AV1 profiles that pass encoder qualification.
For HDR, the desktop capture must deliver a verified FP16 scRGB picture from
an active HDR monitor. The host can enable HDR on its own temporary virtual
output and leaves borrowed and physical HDR settings untouched. When a ten-bit
codec admits an SDR fallback, the client receives the fallback color state
through encrypted control. Windows loopback audio loads `libopus-0.dll` from
the application or another trusted DLL search directory.
An explicit `audio_sink` or `virtual_sink` is a WASAPI render endpoint ID.
[Capture and encoder setup](encode.md#windows-desktop-capture)

On Windows, the frame limiter supports `auto`, `rtss`, and
`nvidia-control-panel`. RTSS uses its installed, verified executable and
existing global profile. NVIDIA Control Panel uses the installed NVIDIA
profile runtime. The host holds the limiter through a paused application and
restores owned overrides when the application ends or is cancelled.

## Linux frame limiter

The frame limiter applies to a game's main command when Amaterasu launches it.
Set the limit to zero to follow the negotiated stream FPS, or use a fixed limit
with up to three decimal places. Proton applies renderer limits through DXVK and
vkd3d-proton. DXVK uses whole FPS. MangoHUD can cap a game or provide the overlay
while Proton caps it. Automatic uses MangoHUD whenever it is available and
falls back to Proton otherwise. The Proton hook also falls back if it cannot
expose the host MangoHUD layer in Steam's container. This choice is independent
of the game and renderer. Proton + MangoHUD keeps the cap in Proton and uses
MangoHUD only for the overlay.

The application keeps its launch policy when the stream pauses and resumes.
Changes apply on the next new game launch. Automatic mode activates for a
prepared Virtual Screen and for catalog entries with an active frame-generation
mode or Lossless Scaling rate. A fixed limit takes priority over the Lossless
Scaling rate and negotiated stream FPS.

### KDE Wayland HDR and Steam games

Enable **KDE Wayland HDR compatibility** in the Linux display settings for games
that need native Wayland. The switch defaults to off. On an HDR stream from a
Wayland desktop, Core supplies `ENABLE_HDR_WSI=1` to direct launches. For Steam
games the Proton hook also supplies `PROTON_ENABLE_WAYLAND=1`. The hook uses the
verified capture color for `PROTON_ENABLE_HDR` and `DXVK_HDR` regardless of that
switch. Both default to 1 for HDR and 0 for SDR, including 10-bit SDR and HDR
fallback. The Wayland flags are omitted on SDR and X11. Explicit values such as
`PROTON_ENABLE_WAYLAND=0` take precedence.

Install the [SDK hook](../sdk/host-runtime/proton/vibeshine_limiter.py) for the
Proton tool the game uses, or rerun the installer to
upgrade the original frame limiter hook. Color support works with the limiter
disabled. Start a new streamed game for the change to take effect.

```sh
python3 packaging/linux/proton/install_hook.py "/path/to/Proton"
```

Run the installer as the Steam user. It preserves existing settings and adds a
hook that is inert without a matching Steam app ID and a live policy from Core.
Core makes the policy available before handing off to Steam, keeps it across a
transport pause, and closes it when the application retires. The Core service
and Steam must run under the same UID. Desktop processes, native Steam games,
already-running games and Lutris handoffs have separate launch paths. Status
reports the provider delivered to the child process or Proton hook. Actual
enforcement depends on the game and renderer.

## Browser verification

The Playwright test launches and restarts the actual core binary with a temporary ordinary database and exercises desktop and mobile layouts. Run against a disposable protected-state broker. Set `VIBESHINE_TEST_CORE` to the absolute binary path and optionally set `CHROMIUM_PATH` to an installed Chromium. From `web/`, run `npm run build` and `npm run test:e2e`. Playwright's Chromium can also be installed with `npx playwright install chromium`.

## Plugin diagnostics

Open **Diagnostics** during a stall or after a restart. **Active actions** shows
operations that are queued or executing, the elapsed and queued times, and the
parent action when a hook invokes another provider. The signed worker stages
list shows the most recent stage each worker reported, keyed by the instance
number shown on its action. The stage arrives on the worker diagnostic channel
and is advisory. The host measures the call and its outcome independently.

**Slow actions and media flows** shows overdue actions, their outcomes, and
the stages the host observed for Moonlight input and video. Slow media flows
include related provider calls with their queue and execution times. Input timing starts
at host receipt and ends when the host observes provider acknowledgement.
Video starts at the captured presentation when its timestamp is usable, or at
the first available capture or encoder observation. The last stage is local
socket acceptance. Admission and paced sends have their own markers. The pacing queue includes
waits for the matching color-state update.
Input uses an 8 ms reporting budget and video uses one negotiated frame period.
Plugin actions use a known adapter budget or a one-second inspection threshold.

**Warnings and failures** retains SDK messages at normal log levels, including
the reason, effect and audit ID when the plugin supplies them. Repeated warnings
within 30 seconds are grouped. The Logs link opens the existing filters for the
plugin. When a warning is logged within a matching action context, the report
includes its action ID.

An administrator or bearer token granted `GET /api/diagnostics` can read the
version 1 snapshot. **Download report** saves that same snapshot as JSON. The
snapshot includes live calls, recent incidents, worker stages, ten-second
timing windows, and counts of dropped observations. Timing windows cover about
30 minutes in memory. Up to 60 slow incidents and 60 warning groups survive
restart in two alternating checkpoints under the database's log directory,
with a combined limit of 8 MiB. A call with no recorded terminal outcome from
the previous process is displayed as **Last observed running**.
