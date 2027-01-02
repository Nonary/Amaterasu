# multiuser

On the active console the Windows multiseat launcher gives each paired client its own standard Windows account by default. With `-ManagedRdp`, console launches run as the signed-in user and only isolated desktops sign in with the paired account. Two local user profiles can share one interactive session in private XInput mode. For separate Windows sessions choose Xbox Series controllers through Vibeshine VHF or wired DualSense controllers through USB/IP. Each host accepts its own client's controller slot zero.

## Choose a desktop in Tsuki

Start one managed host in elevated Windows PowerShell. Replace the example address with the client’s IPv4 address.

```powershell
.\Start-Multiuser.ps1 -Peer 192.0.2.10 -Port 48089
```

Pair the console once. **Launch in console session** streams the signed-in desktop. The first launch of a direct application creates the paired device's standard Windows account. Additional monitors in that desktop share focus.

### Independent desktop on demand

Only enable this option on a host that already supports simultaneous local and remote desktops. A single-session RDP host can disconnect the console. Check that the paired account can sign in through Remote Desktop, that the local listener accepts automatic sign-in and that remote playback is enabled. The launcher makes no changes to Windows logon rights, group memberships or Remote Desktop Services. Use a standard account where possible. An administrator account retains its Windows privileges even though the worker refuses elevated tokens.

Start the managed console with the same state, port and peer as before.

```powershell
.\Start-Multiuser.ps1 -Peer 192.0.2.10 -Port 48089 -Mode xinput -ManagedRdp
```

In Tsuki, enable **Multiseat**, reopen the paired library and choose **More actions → Launch in isolated session** on Desktop or a supported application. The console pairing also authorizes this desktop. No second endpoint or PIN is necessary. A saved preference for isolation still allows a one-time console launch.

**Review existing pairings before enabling this feature.** Under **Devices → Multiseat → Isolated Windows account**, the default blank value opens games in the console user's profile, with that user's files, saves and saved sign-ins. The device's own service account signs in to the isolated desktop, so nobody enters a password. A one-shot SYSTEM helper then starts the streaming worker there as the console user, under a separate passwordless logon with a standard token. Games opened from the library inherit that account. Programs opened from that desktop's taskbar or Start menu run as the service account. The virtual controller admits only the worker's logon, so the console user's other games cannot open it.

The device needs an existing service account that Windows lets sign in through Remote Desktop. The passwordless logon carries no network credentials. Two copies of a game share the same saves, so avoid playing the same save on both desktops. Steam supports one client per Windows profile. When Steam is already open on the console, games started directly on the isolated desktop connect to that client through Steam's `steam_master_ipc_name_override` setting. Open Steam on the console before the isolated session. `steam://` entries still stop there. Windows child sessions are not used for this mode. If the helper stops, the host logs its step number and the launch ends without switching accounts.

For a different local account, run `.\Set-MultiseatAccount.ps1 -UserName "Other User"` in elevated Windows PowerShell as the console owner. Enter the password at the local prompt, then save the same name in the device field. The host stores a Windows DPAPI-protected record under the console user, keyed by the target SID. The target must be signed out and allowed to sign in through Remote Desktop. Repeat after a password change. Use `-Remove` to delete the record. To retain the old generated profile, enter `@paired` on a previously bound device.

- Discovery checks device permissions and controller availability. Launch verifies the selected identity. A pre-existing desktop cannot be adopted. Failed sign-in never selects a different account. End the old session before switching accounts. The new mapping prevents resume of the old desktop.
- On launch a console controller connects to the local RDP listener and starts a limited worker in the new Windows session. The worker verifies a captured frame from its single remote monitor. It retries audio until Windows supplies a render device owned by this session. Standard RDP uses SDR at the requested size. Keyboard and mouse run in that desktop. The controller mutes only its own local RDP playback. Shared gamepad fallback is disabled.
- Reopen the same app from the same paired device and address within two minutes of disconnecting to resume. After the grace period the controller signs out its own desktop, which closes open apps there. **Save work before disconnecting.** Unpairing, an operator disconnect or stopping the host can end the desktop sooner. The Windows profile and saved files persist.

### Independent HDR and XInput

On a provisioned host, add `-ManagedRemoteDisplay` to the `-ManagedRdp` command. The launcher checks the dedicated Sunshine-Idd listener on port 3397 and its inbound blocks. Standard RDP stays on 3389. The remote worker verifies the driver and monitor before applying the requested mode. Use the matching display service, automatic HDR and a client with HEVC Main 10 HDR enabled. A console stream can use a separate extended Sunshine display. See [Sunshine display in an RDP session](#sunshine-display-in-an-rdp-session) for prerequisites.

#### Native controllers with the VHF driver

Add `-ManagedVhf` to use the installed Vibeshine VHF driver without adding DLLs to games. Run `vibeshine-core.exe multiuser-check managed-vhf` to check driver support. Each stream gets one virtual controller. The host returns vibration to the client that owns it.

| Desktop | Streamed controller | Game requirement |
| --- | --- | --- |
| Console | DualShock 4 over HID | Native DualShock 4 support, including compatible SDL games |
| Isolated | Xbox Series | Standard Windows XInput |

With two XInput devices on AllyTwo, one foreground game could receive neutral input even when both streams sent movement. These two profiles let both games respond independently. The console stream does not drive XInput-only games. The built-in gamepad remains usable on the console.

On a handheld, identify the built-in controller's HID collection first. For example, on AllyTwo the built-in interface is the following ASUS device. Verify that the command returns exactly one device on your machine. Do not substitute a hub, an entire USB device or a virtual gamepad.

```powershell
$pad = @(Get-PnpDevice -PresentOnly | Where-Object InstanceId -like 'HID\VID_0B05&PID_1B4C&MI_05&IG_00\*')
if ($pad.Count -ne 1) { throw 'Verify the built-in controller instance ID.' }
.\Start-Multiuser.ps1 -Peer 192.0.2.10 -Port 48089 -Mode xinput -ManagedRdp -ManagedVhf -ConsoleGamepad $pad[0].InstanceId
```

Use **Keep built-in controller enabled** if Armoury Crate asks about an external controller. The console host assigns this collection to its own Windows session before the other user signs in. It removes its assignment on normal teardown. Omit `-ConsoleGamepad` on a machine without an embedded controller. Unselected physical controllers keep their Windows visibility.

Connect each stream with a controller before opening its game. A game can cache controller indices at startup. Select the DualShock 4 in the console game if needed. The isolated game can use XInput index 0. Before a fresh sign-in, the controller requests Windows desktop startup for the managed account only. The main host retains pairing and launches a background worker in the isolated session for capture and input. Resuming an existing session preserves its current desktop. Global input remappers can change which controllers games see.

#### Optional application-local runtime

With `-ManagedRdp` alone, each desktop publishes one private player-one controller for compatible x64 XInput applications. Include the matching library from `SessionXInput` in the application's supported local runtime package and restart the application. Use the same package on both desktops. No private gamepad driver is needed for this mode. The controller setting and pairing permissions still apply. The pad starts neutral, resets on disconnect and returns vibration to its own client.

This option leaves the system controller inventory alone. A game using system XInput directly, Raw Input, HID or GameInput can still see physical hardware. Do not replace Windows files or an existing game library. Use only software that supports a custom local runtime. An application that mixes multiple input APIs must select the private XInput backend.

## Choose a controller mode

| `VIBESHINE_MULTIUSER` | Behavior |
| --- | --- |
| Unset or `0` | Use the host's ordinary controller backend. |
| `xinput` | Give a local account one private XInput controller in compatible x64 game packages. The embedded controller stays available to ordinary Windows XInput. See [profile setup](#private-xinput-on-one-windows-desktop). |
| `vhf` | Use session-bound Xbox Series controllers for XInput games. Requires the Vibeshine VHF gamepad driver with its v2 interface. |
| `sdl` | Allow shared HID opens after checking the USB and HID session assignments. Configure directly launched SDL games to use HIDAPI and the wired DualSense model. |
| `1` | Require an exclusive HID probe before sending input. On AllyTwo, Windows returned a sharing violation and the controller stayed neutral until removal. The host never switches to shared access automatically. |

**For a session-bound VHF setup use `vhf` on both hosts.** Start with XInput slot 0 free on each desktop. Connect the console client with a controller before opening the RDP child, then connect the second client before starting the game. On a handheld, check the embedded controller setting if the launcher reports slot 0 occupied. The plugin leaves physical devices alone. If a different controller already occupies the first slot, the plugin skips attachment. Free the slot and reconnect the client controller. Games that already opened a controller may retain its index until restarted.

Each VHF attachment reserves its own machine-wide driver ID. The plugin takes the session ID from its host process and assigns it to the new Xbox controller and its HID collection. It holds input neutral through device startup, checks both assignments before forwarding reports and retires a pad that loses ownership. Teardown destroys the pad before clearing only its detached assignments. Windows chooses the XInput index from the controllers it exposes to each process. This mode uses no game hooks, SDL overrides or USB/IP listener.

**Experimental isolation.** The plugin verifies that its first pad appears alone at XInput index 0. It asks active VHF hosts in other sessions to confirm that their XInput slot lists stayed unchanged during attachment. Missing confirmation retires the new controller. Processes can cache different device lists. On AllyTwo, with the embedded pad active, an existing XInput reader could see the joining player's stick on a higher slot even when the host saw no change. The plugin now rejects that occupied starting state. Verify the actual games before relying on input separation.

**Use `sdl` only with games that honor the profile.** The [settings](../../sdk/host-runtime/crates/multiuser/src/lib.rs) enable [SDL HIDAPI](https://wiki.libsdl.org/SDL3/SDL_HINT_JOYSTICK_HIDAPI), disable competing input backends including [Raw Input](https://wiki.libsdl.org/SDL3/SDL_HINT_JOYSTICK_RAWINPUT), and [filter by USB model](https://wiki.libsdl.org/SDL3/SDL_HINT_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT). On AllyTwo, HID enumeration in the desktop session separated two identical USB/IP controllers. The model filter keeps unrelated controllers such as AllyTwo's built-in gamepad from taking player one. Other wired DualSense devices in that desktop can still appear.

Treat these modes as game compatibility features. In the USB/IP test, Windows Raw Input listed both test devices, and an ordinary process with a known path could open the other controller. Steam Input, other remappers and games that ignore SDL settings need separate testing. Keep separate players in different Windows sessions.

## Private XInput on one Windows desktop

Use separate local Windows users, a trusted installed Tsuki Private Gamepad UMDF package and a game distribution built with the matching private x64 runtime. Source for both is in libvirtualgamepad's `private-xinput` directory. The package builder generates separate export tables for XInput 1.1/1.2, 1.3, 1.4 and 9.1.0, including the SDK ordinals used by 1.4 games. Ordinary Windows XInput continues to report the physical controller. Do not overwrite an installed game, a vendor runtime or Windows libraries. System-only loaders, protected games, Steam Input and other controller APIs are outside this mode.

### Managed accounts (default)

Start the managed console as above. Keep the packaged `Amaterasu-Worker.ps1` beside the host, readable by standard users. Use a trusted installation directory. Check readiness with `-Check` before launching. The check creates no player account. Private controllers require the matching driver and runtime. Use distinct client identities for independent player accounts.

On the first application launch the plugin creates a non-administrator account and Windows loads its profile. No listener or Windows sign-in prompt is needed. The pairing ID selects the profile. The saved name supplies a readable label such as `svc-amaterasu-ally`. Long names use `svc-ama-` to stay within 20 characters. The plugin filters punctuation, supplies a fallback for an empty label and tries a pairing-derived suffix on collision. It never adopts or resets an existing account by name.

The plugin keeps a random password and the original Windows SID in its own administrator-protected state store. The account and profile persist through disconnect, host restart and client rename. Unpairing revokes client access but preserves local files. A new pairing identity receives a separate account. Do not delete the protected store or replace a managed account to migrate a profile. Missing bindings, mismatched SIDs and failed logons cannot redirect a game to the desktop user. Keep game installations readable by standard users. Personal saves, per-user software configuration and Steam logins are separate.

Private XInput and the GPU limiter bind to the same verified account. The account is independent of gamepad permission. The ordinary host outside multiseat mode, explicit USB/IP or VHF modes and separate Windows desktops keep their existing behavior. For a manual host set `VIBESHINE_MULTIUSER=xinput`, leave `VIBESHINE_MULTIUSER_PLAYER` unset and use `VIBESHINE_MULTIUSER_PROFILE=1` only on the isolated endpoint.

### Explicit local profiles

Use `-PlayerName` to keep an existing manually configured profile. To keep games on the signed-in account, pass `-PlayerName $env:USERNAME`. Existing fixed-game listener configurations require the explicit player name on the second endpoint.

1. Run the two commands below in separate elevated Windows PowerShell consoles, from the package directory. Replace the example IP and local user names. Verify driver readiness with `-Check`. Each host has its own state and pairing.
2. From the second standard user's interactive PowerShell on the same desktop, run the listener shown below once for each approved game. It accepts launch and close requests from the named desktop user in the local session. The fixed program and working directory stay with the player. No password, path or command line is sent over the pipe. Keep this process open. The listener must be ready before the virtual display is created.
3. Configure the profile host to use a per-client extended virtual display. Keep the first host on its existing physical desktop. On both hosts select Desktop Duplication (`capture=ddx`) before streaming. Windows may briefly interrupt capture when it adds or removes a display. Use matching application IDs and names in both libraries. Set the second library's game command to the final line below with an absolute path to the packaged script. Request the isolated seat using Tsuki's existing Multiseat setting.
4. Use an approved local script execution policy in each account. Both launcher ends must be unelevated. The opt-in profile endpoint represents a separate user and display in the same session. Its desktop, focus, audio and keyboard or mouse input are still shared. Avoid running desktop programs that rely on exclusive focus.

```powershell
.\Start-Multiuser.ps1 -Peer 192.0.2.10 -Port 48089 -Mode xinput -PlayerName $env:USERNAME
.\Start-Multiuser.ps1 -Peer 192.0.2.10 -Port 48189 -Mode xinput -PlayerName PlayerTwo

# Local listener running as PlayerTwo
.\Start-ProfileGame.ps1 -PlayerName PlayerTwo -DesktopUser PlayerOne -Game Shooter -Program 'C:\Games\Shooter\shooter.exe' -NewDisplay

# Application command on the profile host
powershell.exe -NoProfile -NonInteractive -WindowStyle Hidden -File "C:\Games\Amaterasu\Start-ProfileGame.ps1" -PlayerName PlayerTwo -Game Shooter
```

With `-NewDisplay`, the listener requires exactly one new extended, non-primary display since startup. It follows only the launched game's main window until exit or disconnect. It fits borderless windows to the display and keeps decorated windows inside its work area. It skips minimized windows and checks for a replacement main window. A game that explicitly restores its window on the primary display can appear there briefly before the listener receives the location event and corrects it. This mode cannot force an exclusive fullscreen game to choose a particular graphics output. Omit the switch for games that manage their own output.

Use a direct game executable whose lifetime follows the game. The profile worker requests normal closure when its client exits. If the game refuses, it waits for the player to close that game before accepting another launch.

### HDR and high refresh on the extended display

On the profile host, select `virtual_display_mode=per_client`, `virtual_display_layout=extended`, `dd_refresh_rate_option=auto` and `dd_hdr_option=auto`. For PyroWave, enable `pyrowave=true` and set `STREAMING_PYROWAVE_LIBRARY` in that host's environment to the absolute path of the trusted encoder DLL before starting it. Keep the library in a location protected from modification by other users.

On a Tsuki client with an HDR-capable output, request both the video profile and the mode. For example, use `--profile=pyrowave10-hdr --mode=1280x720x120 --bitrate=60000` for the game stream. A 120 Hz mode alone does not request HDR. Check the display's active refresh rate and HDR state, the negotiated stream format, and the client's delivered frame rate separately. Capture, encoding, network and decoding can all limit frame delivery.

The SDK application hook reserves a neutral account-bound controller before game launch. A desktop without an application can use the first controller event to acquire an explicitly configured pad. A managed account requires an application launch. Only client slot zero is used. State and motor feedback travel through the existing SDK input and feedback hooks. Pause neutralizes the pad, resume can reuse the application's reservation and closing the application releases the handle. A failed attachment leaves the private pad disconnected. It cannot switch the stream to shared devices. Only the plugin or an explicit local override selects the Windows identity. Two hosts configured for the same user cannot own independent pads.

## Start a supervised host

Use the x64 package in a trusted directory. Run Windows PowerShell as administrator under your own interactive account. Install the Vibeshine VHF gamepad driver for `vhf`, or [usbip-win2](https://github.com/vadimgrn/usbip-win2/tree/55e1fa7f0c2157017b02dc1f3236e98169a535e4) for `1` or `sdl`.

Replace the example addresses with the Moonlight clients. Use separate base ports and states. The first command runs on the console. Run the second in an existing RDP desktop. The example selects XInput. Substitute `-Mode sdl` for SDL HIDAPI or omit the mode for exclusive USB/IP.

```powershell
.\Start-Multiuser.ps1 -Peer 192.0.2.10 -Port 48089 -Mode vhf
.\Start-Multiuser.ps1 -Peer 192.0.2.11 -Port 48189 -Mode vhf
```

Use `-Check` to inspect the shell, display, default audio candidate and selected controller driver before starting the host. Run `vibeshine-core.exe multiuser-check vhf` to include the VHF driver and slot 0 report. Omit `vhf` for USB/IP. This probe does not create a gamepad or record sound. `-RequireRemoteDisplay` requires the Sunshine remote monitor described below. Each launcher locks its own `%LOCALAPPDATA%\Amaterasu\multiuser-PORT` directory, allows the supplied peer plus loopback and checks the HTTP, HTTPS, management and RTSP listener ports on its own host process. Keep a database's configured port aligned with the launch argument. Open the printed HTTPS console and approve only the intended pairing. `-Background` requests below-normal priority for the streaming host. Games and GPU scheduling keep their own settings.

### Windows child desktop

As an alternative to the second command, run the following in a second elevated Windows PowerShell on the console. This path requires Windows child sessions already enabled before sign-in, a running Remote Desktop Services service, Task Scheduler, Explorer and the Microsoft Remote Desktop ActiveX control. Use an STA PowerShell process.

```powershell
.\Start-Multiuser.ps1 -Child -Peer 192.0.2.11 -Mode vhf -Check
.\Start-Multiuser.ps1 -Child -Peer 192.0.2.11 -Port 48189 -Mode vhf -Width 1920 -Height 1080
```

The launcher opens a visible [Windows child session](https://learn.microsoft.com/en-us/windows/win32/termserv/child-sessions) under the **same Windows account**. Both desktops share files, account privileges and the user's Steam profile. Use separate Windows users for separate profiles. Windows limits this mechanism to one connected child. An existing child is left alone. No password, Windows account, listener or machine policy is configured.

Keep the launcher open between streams. Disconnecting a viewer or quitting a game leaves that Windows child signed in. Signing out of the child ends it. Creating a new child can trigger a local Windows sign-in prompt even with both Moonlight pairings intact. Windows controls automatic sign-in. The launcher allows five minutes for the local dialog and never saves credentials.

For a launch without a Windows credential dialog, use `-Child -AutomaticSignInOnly` from Windows PowerShell 5.1. This asks the [RDP client to suppress credential prompts](https://learn.microsoft.com/en-us/windows/win32/termserv/imsrdpclientnonscriptable5-allowpromptingforcredentials) and gives Windows up to 45 seconds to connect. If Windows cannot authenticate the child, the launcher stops before starting the child host. `-Check` alone does not test a sign-in.

[Disconnect reason 2055](https://learn.microsoft.com/en-us/windows/win32/termserv/imstscaxevents-ondisconnected) indicates a Windows logon failure. [PIN sign-in has limitations in child sessions](https://learn.microsoft.com/en-us/power-automate/desktop-flows/run-desktop-flows-pip#limitations-of-child-session-mode). If the console uses Windows Hello, try Password at the next normal console sign-in after enabling child sessions. To keep working in the current console, omit `-AutomaticSignInOnly`, complete the Windows dialog locally once and keep the child launcher open. A Moonlight pairing cannot resolve a Windows logon failure.

Before creating a child, the launcher pauses the standard quoted `steam.exe` sign-in command with `-silent` in the current user's Run key. The child shares that key with the console. A separate helper keeps the original value in memory and restores it one minute after the child's Explorer starts or when the launcher closes, whichever comes first. It preserves edits and deletions. It leaves a missing value alone and refuses an unfamiliar command. An interrupted helper or a power loss can leave auto-start off. Check Steam's startup preference after such an interruption. Other startup tasks, links and third-party launchers are outside this protection.

The launcher uses an on-demand interactive task for the current user in the new session. It requests that user's highest available privileges to run the seat host. The worker checks its actual desktop, parent process and shell before launching. The launcher disables RDP clipboard, drive, printer, device and microphone redirection and starts the host without desktop text grants. Keep the window open during play. Closing the window requests graceful host shutdown, removes the transient task and disconnects the child. A disconnect can leave applications running. Save work and sign out **inside the child** to end the desktop. After a launcher crash, inspect the existing desktop and any remaining `Amaterasu-Child-` task before retrying. The task has no triggers.

### Sunshine display in an RDP session

| Presenting desktop | Display behavior |
| --- | --- |
| Local console | Existing Sunshine console driver and temporary display leases. |
| Standard Microsoft RDP, including an ordinary child session | Windows selects its own remote display. Launch at the desired size, omit `-RequireRemoteDisplay` and use the existing desktop. An explicit Sunshine virtual request cannot be fulfilled here. |
| RDS provider that selects `SUNSHINE_REMOTE_IDDCX` | The host reserves the existing sign-in monitor and can request mode, refresh, rotation, scale and HDR. |

Check the actual display inside the child after sign-in. A package listed by `pnputil /enum-drivers` only proves staging. A present display with hardware ID `RdpIdd_IndirectDisplay` and driver `rdpidd.inf` is still on the Microsoft path. The Sunshine hardware ID must come from the [RDS provider](https://learn.microsoft.com/en-us/windows/win32/api/wtsprotocol/nf-wtsprotocol-iwrdswddmiddprops-gethardwareid) while Windows creates the session. The ActiveX child launcher cannot select an unrelated named listener.

The third path needs Windows build 26100 or later, the [remote driver](https://github.com/Nonary/libvirtualdisplay/tree/terminal_isolation) built with protocol 3.10 support, a signed driver package installed before session creation, and an RDS provider that selects its hardware ID. The Windows host archive supplies the user-mode programs only. Installing the console driver or the host service cannot select a different RDP provider. See Microsoft's [remote display driver model](https://learn.microsoft.com/en-us/windows-hardware/drivers/display/iddcx1.4-updates-for-remote-idds).

1. With virtual streams stopped, install the matching service using `.\Install-DisplayService.ps1`. If an older service is installed, remove it first with `.\Install-DisplayService.ps1 -Remove`.
2. In the **remote desktop**, run `.\vibeshine-core.exe drivers check`. Expect a ready Sunshine **Remote** Display Driver and one verified monitor. Missing or ambiguous devices cannot be configured. An ordinary Microsoft desktop can still be captured when automatic selection finds no Sunshine remote interface.
3. On an idle test seat, run `.\vibeshine-core.exe remote-hdr-check 1920 1080 120000`. Arguments are desktop width, height and refresh in millihertz. This temporarily changes the display. It checks active HDR, actual refresh, pinned DXGI output and a native FP16 capture frame, then compares the driver settings and Windows output with their starting state. It saves no pixels. A failure may require inspecting the display before reuse. This probe cannot certify PQ encoding or the pixels on the client.
4. Request HDR and a compatible 10-bit codec in Moonlight. Keep automatic HDR enabled. Set **Remote display rotation** and virtual scale in the Windows web console. For 90° or 270° rotation request the final portrait dimensions. A positive scale sets a percentage. Preserve and automatic scale keep the existing remote driver value. Viewers share an existing screen. Additional private Remote Monitor sessions require their own displays.
5. Exercise SDR, HDR, a changed refresh, portrait/landscape, pause, resume and quit. Verify that the other desktop's mode, color and audio stay unchanged. Quit releases the settings reservation. A paused game can retain it. A lost pipe triggers service rollback only when the device and last settings still match. A conflicting change can leave that device reserved until service restart.

### Persistent RDP seat tuning (architecture, live resize, DPI scaling, and refresh rate)

When supervising a persistent loopback RDP seat on Windows 11 (verified on build 26100/26300 with `termsrv.dll` `10.0.26100.10248`), the following architecture and empirical behaviors were verified:

#### Console-side RDP ActiveX supervisor architecture

Running a persistent loopback RDP seat (`127.0.0.2:3389`, NLA enabled, zero external TCP `3389` firewall rules) from a lightweight console-session WinForms supervisor host provides low-latency reconnect, live resizing, DPI control, and audio isolation without popping windows or stealing focus on the console desktop:

- **Hidden non-activating ActiveX container:** Host `MsRdpClient10` inside a `WS_EX_NOACTIVATE` offscreen window positioned off-screen so it never steals keyboard focus or taskbar space from the physical console user.
- **Required ActiveX properties (`AdvancedSettings8` / `NonScriptable5`):**
  - Keep `ColorDepth = 32` (DXGI Desktop Duplication requires 32-bit color and DWM enabled).
  - **Enable full LAN visual/animation flags (order matters):** Set `NetworkConnectionType = 6` (`LAN`) **first** and `BandwidthDetection = false`, then set `PerformanceFlags = 0x00000180` (`TS_PERF_ENABLE_FONT_SMOOTHING | TS_PERF_ENABLE_DESKTOP_COMPOSITION` with all `TS_PERF_DISABLE_*` bits cleared) and `SmoothScroll = 1`. Setting `PerformanceFlags` before `NetworkConnectionType` lets the RDP client overwrite it with a low-bandwidth profile that strips Windows UI click/menu/window animations.
  - Set `SmartSizing = false`, `DynamicResolution = false`, `DisplayConnectionBar = false`, `Compress = 0`, `BitmapPeristence = 0`, `BitmapPersistence = 0`, and `ShadowBitmap = 0` to lower TermService CPU overhead and prevent hidden offscreen windows from overriding the seat's desktop geometry.
  - Set `AudioQualityMode = 2` (high-quality / uncompressed loopback PCM) when using redirected session audio.
  - Disable unused redirections to prevent Print Spooler and Windows Defender CPU spikes (observed in multi-seat deployments): `RedirectDrives = false`, `RedirectPrinters = false`, `RedirectPorts = false`, `RedirectSmartCards = false`, `RedirectClipboard = false`, `RedirectDevices = false`, `RedirectPOSDevices = false`, `RedirectDirectX = false`, plus `RedirectDynamicDrives = false` and `RedirectDynamicDevices = false` via `IMsRdpClientNonScriptable5`.
- **Process-local audio isolation (`ConsoleAudioMuter`):** Embed a WASAPI `ISimpleAudioVolume` muter that locates and mutes the supervisor process's own audio session on the default console render endpoint before connecting, registers an `IMMNotificationClient` callback (or re-checks the default endpoint on each tick) to re-apply the mute if the console default playback device changes, and restores the original mute state on clean exit.
- **Per-session audio endpoint rules:** Leave both `audio_sink` and `virtual_sink` **unset** in the seat's database so Amaterasu captures the session's default `Remote Audio` device directly. Explicitly naming `Remote Audio` can re-role the endpoint (`audio_sink`) or rewrite its wave format (`virtual_sink`), breaking loopback capture. Note that Microsoft Remote Audio is stereo (2.0); surround game audio downmixes cleanly.
- **Sleep/wake, session-switch, and console-takeover recovery:** Subscribe to `SystemEvents.PowerModeChanged` and `SystemEvents.SessionSwitch` to re-establish the hidden RDP session and audio mute after sleep/unlock. Guard against Fast User Switching / console takeover by checking whether the seat account currently owns `WTSGetActiveConsoleSessionId()` before launching or supervising a seat core (never start a seat core on the physical console desktop).
- **First-logon and secure-desktop readiness:** For newly created seat accounts, suppress the first-logon privacy experience (`DisablePrivacyExperience = 1`) and wait for `OpenInputDesktop` / `explorer.exe` before starting the streaming host. Note that UAC prompts (`PromptOnSecureDesktop = 1`) switch away from the user desktop and interrupt capture until dismissed.

#### Live client-resolution matching across Launch and Resume

`global_prep_cmd` only receives `SUNSHINE_CLIENT_WIDTH`/`APOLLO_CLIENT_WIDTH` when an Apollo-dialect extension session plan is active, and is skipped on resume. For universal client-resolution matching across standard Moonlight, Artemis, Tsuki, and VoidLink clients (both Launch and Resume), load a trusted portable session library via `--trusted-session-library ABSOLUTE_PATH`:

- The `streaming_plugin_v1` `prepare` callback receives exact `stream->width`, `stream->height`, `stream->fps`, and `VS_RESUMING` synchronously before DXGI capture starts (within the 100 ms PLAY preparation budget).
- Forwarding the requested size over a local named pipe (`\\.\pipe\AmaterasuSeatResize_<seat>`) using a simple single-line request (`RESIZE <width> <height> <fps>\n` or `STATUS\n` returning JSON/OK) to the console-side RDP ActiveX supervisor that invokes `IMsRdpClient10::UpdateSessionDisplaySettings` resizes the seat desktop live in ~0–16 ms with zero disconnect.
- Offload config persistence off the pipe reply path so `prepare` returns well inside the 100 ms budget, and cap any `WaitNamedPipeW` retry (e.g., 40 ms).
- Always set `outcome->action = VS_FULFILLED` and return `VS_OK` from plugin callbacks so a resize helper issue never blocks streaming.
- Once `--trusted-session-library` is active, **remove any legacy `global_prep_cmd` PowerShell resize script** from the seat's `core.sqlite` so streams do not spawn unnecessary PowerShell processes on launch.

See [`examples/rdp_seat_resize_plugin.c`](../../examples/rdp_seat_resize_plugin.c) for a standalone zero-dependency (`kernel32.lib`) reference implementation.

#### Native touch cursor visibility in RDP (`POINTER_FEEDBACK_NONE` vs `POINTER_FEEDBACK_DEFAULT`)

In `host-runtime/crates/core/src/moonlight/input/direct/windows.rs`, Amaterasu creates its synthetic touch device with `CreateSyntheticPointerDevice(PT_TOUCH, CONTACTS, POINTER_FEEDBACK_NONE)`. Live `GetCursorInfo()` measurements on Windows 11 build 26300 show opposite behavior between the physical console session and a standard Microsoft RDP (`RdpIdd`) session:

| Session | Feedback mode | Before `DOWN` | During `DOWN` | After `UP` |
| --- | --- | --- | --- | --- |
| Console (Session 1) | `POINTER_FEEDBACK_NONE` (`3`) | `0x1` (`SHOWING`) | `0x2` (`SUPPRESSED`) | `0x2` (`SUPPRESSED`) |
| RDP (Session 2, `hid=0`, `SM_DIGITIZER=0`) | `POINTER_FEEDBACK_NONE` (`3`) | `0x2` (`SUPPRESSED`) | **`0x1` (`SHOWING`)** | `0x2` (`SUPPRESSED`) |
| RDP (Session 2, `hid=0`, `SM_DIGITIZER=0`) | `POINTER_FEEDBACK_DEFAULT` (`1`) | `0x2` (`SUPPRESSED`) | **`0x0` (`HIDDEN`)** | `0x2` (`SUPPRESSED`) |

On standard RDP sessions, `POINTER_FEEDBACK_NONE` un-suppresses the mouse cursor during touch contact, causing the mouse pointer to pop visible on top of native touch input. Using `POINTER_FEEDBACK_DEFAULT` (or checking whether the host is running in a remote session) hides the cursor properly during touch contact. Note that `EnableCursorSuppression` (`HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System`) is `1` on both sessions, and `RAW_INPUT_DEVICES` inside RDP reports `hid=0` (`SM_DIGITIZER=0x0`).

#### RDP capture backend (do not force `"capture": "ddx"`)

On standard Microsoft RDP (`RdpIdd`) sessions, forcing `"capture": "ddx"` can cause Amaterasu to repeatedly open temporary Windows Graphics Capture (WGC) sessions every 2–12 seconds (logged alongside `Windows Graphics Capture supplied no valid compositor QPC timestamp`), which flashes the Windows 11 capture border around the display because `graphics_capture.rs` does not call `SetIsBorderRequired(false)`. Leave `"capture"` **unset** (default) on RDP seats unless explicitly testing a build that suppresses the WGC border.

#### RDP DPI scaling (`MS-RDPBCGR`)

- **Always send both scale properties together:** Set both `DesktopScaleFactor` (one of `100, 125, 150, 175, 200, 250, 300, 400, 500`) and a valid companion `DeviceScaleFactor` (`100` neutral, `140`, or `180`) unconditionally on connect via `IMsRdpExtendedSettings::Put`. Omitting `DeviceScaleFactor` (or skipping both when scale is `100`) causes Windows RDP to inherit the console monitor's DPI.
- **Pass millimeter physical dimensions on live resize:** When calling `UpdateSessionDisplaySettings`, compute `physicalWidth` and `physicalHeight` in millimeters consistent with the target DPI (`round(pixels * 25.4 / (96.0 * desktopScale / 100.0))`). On Windows 11 build 26100/26300 this updates both physical `DEVMODE` resolution and effective monitor DPI (`GetDpiForMonitor`) live with zero disconnect (verified toggling `1920x1080` at 96 DPI / 100% ↔ `2560x1440` at 120 DPI / 125% and holding `192x192` DPI / 200% across `2532x1170` ↔ `2560x1440`).
- **Check `IgnoreClientDesktopScaleFactor`:** Ensure `HKLM\SYSTEM\CurrentControlSet\Control\Terminal Server\WinStations\IgnoreClientDesktopScaleFactor` is `0` (or unset). When set to `1`, Windows RDP ignores client-requested `DesktopScaleFactor` values.

#### RDP compositor refresh rate (`DWMFRAMEINTERVAL`)

An RDP seat streams its session surface, so DWM's composition interval caps the seat's effective frame rate regardless of what the streaming host advertises:

| `DWMFRAMEINTERVAL` (ms) | Effective DWM rate |
| --- | --- |
| `33` | ~30 Hz |
| `16` | ~62 Hz |
| `8` | ~125 Hz |
| `6` | ~166 Hz |
| `4` | ~250 Hz |

- Set `DWMFRAMEINTERVAL` (`REG_DWORD`) under both `HKLM\SYSTEM\CurrentControlSet\Control\Terminal Server\WinStations` and `...\WinStations\RDP-Tcp`. Values below `2` are ignored by Windows and fall back to ~32 Hz. Changes take effect only on newly created RDP sessions (logoff/re-login required).
- Verify the actual rate empirically **inside** the RDP session by timing `DwmFlush()` calls (for example, 240 calls at `DWMFRAMEINTERVAL = 8` measured `125.1 fps` / `7.995 ms` per frame on Windows 11 build 26300) rather than relying on the registry value alone. Note that `DwmGetCompositionTimingInfo` may return `0x88980090` in standard RDP sessions while `DwmFlush()` remains accurate.
- Track the last requested client FPS in the supervisor/dashboard and warn when `clientFps > effectiveHz` so operators know when to lower `DWMFRAMEINTERVAL` (e.g., `8 ms` for 120 fps clients or `6 ms` / `4 ms` for higher refresh targets).

#### Loopback RDP, encoder probing, and supervision notes

- **Keep 32-bit color and DWM enabled** (`ColorDepth = 32`) because DXGI Desktop Duplication requires them.
- **Leave `adapter_name` unset in RDP seat databases:** Explicitly setting a physical GPU `adapter_name` inside an RDP session's `core.sqlite` can drop `ServerCodecModeSupport` to `1` (`MaxLumaPixelsHEVC=0`). Leaving it unset lets auto-selection preserve full NVENC H.264/HEVC/AV1 support (`ServerCodecModeSupport=1770241`).
- **Set `virtual_display_mode` to `"disabled"` in RDP seat databases:** Standard Microsoft RDP seats cannot host Sunshine Virtual Display outputs; leaving `virtual_display_mode` unset (defaulting to `"per_client"`) triggers two avoidable virtual-display preparation warnings on every stream launch.
- **Redirect stdout/stderr to real OS files** when launching `vibeshine-core.exe` from a background PowerShell supervisor (`Start-Process -RedirectStandardOutput / -RedirectStandardError`). Closing anonymous pipes can cause a Rust runtime abort (`0xc0000409`).
- **Disable per-seat background capture and inherited startup noise** strictly under the seat user's hive (`GameDVR\AppCaptureEnabled = 0`, `GameConfigStore\GameDVR_Enabled = 0`, and per-user `StartupApproved` overrides for unnecessary `HKLM\Run` / common startup entries) without altering the console user's profile.
- **Per-seat gaming and desktop UX registry defaults:** Fresh Windows accounts inherit desktop defaults that differ from a tuned console profile. Under the seat user's hive only, disable Enhance Pointer Precision (`Control Panel\Mouse`: `MouseSpeed = "0"`, `MouseThreshold1 = "0"`, `MouseThreshold2 = "0"`), enable live window dragging (`Control Panel\Desktop`: `DragFullWindows = "1"`), ClearType (`FontSmoothing = "2"`, `FontSmoothingType = 2`, `FontSmoothingOrientation = 1`), and full UI animations (`Control Panel\Desktop\UserPreferencesMask = 9E 1E 07 80 12 00 00 00`, `WindowMetrics\MinAnimate = "1"`, `Explorer\VisualEffects\VisualFXSetting = 1`, `Explorer\Advanced\TaskbarAnimations = 1`, `ListviewAlphaSelect = 1`, `ListviewShadow = 1`, `DWM\EnableAeroPeek = 1`, `AlwaysHibernateThumbnails = 1`), and match `Control Panel\Cursors\CursorBaseSize` (e.g., `48` at 200% DPI) to avoid tiny cursors. Log off and reconnect the RDP seat so Explorer picks up all animation settings.
- **Steam single-instance IPC note:** A plain `steam.exe` without `-master_ipc_name_override` reads machine-wide `HKLM\SOFTWARE\WOW6432Node\Valve\Steam\SteamPID` and hands launches to whichever Steam instance is already running. Amaterasu handles concurrent Steam profiles via `-offlinemode` and profile login checks; avoid manually running plain `steam.exe` across competing seats with the same remembered login.
- **Concurrent NVENC capacity monitoring:** Check live encoder session count with `nvidia-smi --query-gpu=encoder.stats.sessionCount --format=csv` rather than assuming static consumer session limits.
- **VHF gamepad device node ID:** For `VIBESHINE_MULTIUSER=vhf`, confirm the virtual gamepad device node uses `ROOT\VIBESHINEVIRTUALGAMEPAD\0000` (not legacy `ROOT\VIBESHINEVHFGAMEPAD\0000`) when verifying with `vibeshine-core.exe multiuser-check vhf`.
- **On-device soft keyboard input (`InputEvent::Text`) on Windows:** On Amaterasu v1.0.8, `Streaming-SDK` `modules/host/input-devices/src/windows.rs:153` drops `InputEvent::Text` (`_ => Ok(Some("The input event has no Windows desktop mapping"))`), so typing from a client's on-screen keyboard produces no characters on either console or RDP seats until upstream adds `KEYEVENTF_UNICODE` injection. As a local workaround, enable Windows' built-in Touch Keyboard auto-invoke per seat user (`HKCU\Software\Microsoft\TabletTip\1.7`: `EnableDesktopModeAutoInvoke = 1` and `TouchKeyboardTapInvoke = 2`, both `REG_DWORD`).
- **Observed RDP capture, audio, and autosync warnings:**
  - `Could not open Windows desktop capture: The DXGI and GDI monitor coordinates disagree before Windows Graphics Capture` (falls back to DXGI Desktop Duplication), and `DXGI supplied the hardware pointer separately from the desktop image` during RDP capture.
  - `Local audio routing unavailable: The desktop audio provider captures an output but does not change playback routing` (route audio to a non-playing sink if local host sound must be muted).
  - `Could not sync the lutris game library: The local game library was not found` repeats on Windows every ~60 s as harmless WARN noise.
- **Network hardening:** Bind the persistent RDP seat exclusively to loopback (`127.0.0.2:3389`), keep Network Level Authentication (NLA) enabled, and keep zero inbound external TCP `3389` firewall Allow rules.

### Sound and sharing

On remote desktops, all multiuser modes require a WASAPI render device with a Windows session assignment. The host prefers its assigned default, then a unique active assigned device. An explicit sink must belong to that desktop. Lost ownership stops that audio route. Video and controls can continue without sound. Supply a session-specific endpoint through the Windows audio provider when the desktop has none. The launcher does not install a virtual audio driver, forward a Moonlight microphone or isolate the Windows mixer. Windows Remote Audio can omit its device instance property. Amaterasu resolves the full MMDevice ID to a software device in that case and still requires the same Windows session assignment.

Run the child launcher in its own PowerShell process. Its embedded RDP client normally plays child audio into the parent mixer, where a console stream could pick it up. Before connecting, the launcher mutes its own process-local playback session on the default console endpoint. It checks that mute and endpoint during the connection and restores a mute it applied on normal exit. Leave that playback device selected. A changed device or lost mute interrupts the supervised child. Check for changes in the app volume mixer after an abnormal exit. A separately managed RDP client needs its own playback isolation.

On two reserved, otherwise quiet desktops, run the ignored `wasapi::tests::paired_session_loopback` test from the Windows audio crate with `libopus-0.dll` alongside the test executable. Set `STREAMING_TEST_START_MS` in both processes to the same future Unix time in milliseconds, less than a minute ahead. Set `STREAMING_TEST_WASAPI_WAVE` to a different local notification WAV on each desktop lasting between one and three seconds. The four legs play console only, child only, both and neither. Each reopens WASAPI and decodes Opus locally. Compare both logs. An inactive leg must have no decoded signal above 256 on the signed 16-bit scale, and the paired active peaks should match their distinct solo peaks. This checks Windows mixing and capture separately from network delivery and client playback.

Multiuser disables automatic desktop text access. A manual host can opt into specific operations through `VIBESHINE_DESKTOP_TEXT_GRANTS`. The launcher always clears those grants.

## Player GPU budget

**Player GPU budget (%)** is a soft target for a player's share of the game's busiest graphics or compute engine. It defaults to 60%. Each host can pace one x64 game per application job. The host does not reserve GPU time, set GPU priority or guarantee a minimum frame rate.

1. For [two profiles on one desktop](#private-xinput-on-one-windows-desktop), use a separate Windows account for each player. Update the host, packaged worker and game add-on together. For explicit listener setups also update both copies of `Start-ProfileGame.ps1` and restart the listener. Run `vibeshine-core.exe multiuser-check xinput` on the active console. For a remote desktop run `vibeshine-core.exe multiuser-check` or add `vhf` for the VHF report. The `pacing` field checks the desktop and GPU counters. Account ownership, launch job and presentations are verified during play.
2. Use a game that permits [ReShade with full add-on support](https://reshade.me/). Copy the package's `addons\AmaterasuSeat.addon64` to that game's configured ReShade add-on directory. Restart the game and check that ReShade lists the add-on. ReShade itself is separate. Skip this feature for games that prohibit add-ons. Remove the file with the game closed to uninstall it.
3. In that host's web console, open **Advanced capture and pacing → Frame limiter**. Select **Automatic**, turn on **Always limit rendered frames**, and set the FPS ceiling (10–1000, or 0 to follow the existing automatic rate policy). Save the limiter settings. Open **Plugins → Multiseat** and choose a budget from 10 to 100%. **Borrow unused GPU capacity** defaults to off. Save and start the game from Moonlight. Use the game executable as the main command for a direct launch. Use the fixed game command only for a manually configured second-profile listener. Automatic limiting requests use the same seat policy. **None** disables limiting.
4. Look for the host's debug message `Seat pacing GPU` on the first cap and on changes. It shows the adapter, physical GPU, engine, game, seat and total busy percentages, presentations per second and current ceiling. Presentation rate measures the selected swap chain and can differ from encoded or displayed FPS.

The plugin imports valid budget and borrowing settings from the previous frame limiter page on first registration. Later changes in the plugin editor take precedence. The controls appear only on hosts running the plugin.

The plugin checks the Windows session, PID, creation time and launch job. For an explicit profile handoff, the listener passes the local pipe client's PID to the game. The plugin verifies the game's account and requires that older client to stay in the same launch job. Ordinary console games, unrelated launcher handoffs, Desktop streams and ambiguous groups of games receive no command. In multiuser mode the host skips RTSS, NVIDIA Control Panel and global VSync edits even if a provider is selected. Existing third-party limits can still apply.

Windows GPU Engine counters measure execution time. On a shared desktop each player pays for the game and other processes with that player's verified Windows account in the same session. A remote desktop uses the whole remote session. Other players, other sessions and unidentified processes contribute only to total engine load. The plugin checks physical headroom separately for borrowing and sustained contention. It excludes copy and video engines and keeps adapters and parallel nodes separate. With borrowing on, the target can rise to 92% while other activity on that engine stays near idle. It returns to the configured budget when that demand resumes.

The controller samples roughly every 0.4 seconds. Two over-budget samples can lower the cap by up to 35% per adjustment, with a 10 FPS floor. Below budget, three samples near full utilization with a fall in presentation rate allow a single reduction of at most 15%. Recovery takes three samples with spare capacity and raises the cap by 2.5% at a time. Missing counters, stalled presentations, an ambiguous game or a disconnected desktop release pacing while the host retries. A Moonlight pause clears the cap and resume starts fresh. The game ignores commands after 600 ms without renewal.

### Check pacing with two profiles

Launch both copies of the same game at once with distinct ceilings and borrowing off. Run a GPU workload under one account at a time. Compare Windows per-process GPU counters with the game's and player's percentages in the debug log. Check that the other player keeps their own ceiling with headroom available. Load both games, then pause and resume each one separately. Confirm that only the paused game loses its limit and that each private controller reports only its own input and vibration.

### Check pacing on two desktops

- Run two instances of the same game on console and remote desktops. Verify separate PIDs, an unchanged console frame rate limit and unchanged RTSS, NVIDIA and VSync settings. Compare the host log with the corresponding Windows GPU Engine running-time deltas and the game's own frame counter.
- With a 60% budget and borrowing off, verify a stable cap near 60% seat use, a decrease near 75%, and gradual recovery near 30% when the console uses 50%. At 95% total with the seat at 35%, expect a hold. At full load with the seat at 30%, check that only sustained delivery loss triggers a reduction. Try borrowing with the console idle, then resume its load.
- Pause and resume Moonlight, disconnect and reconnect the remote desktop, quit and relaunch the game, and try a game without the add-on. Verify the old cap clears and a new one requires fresh measurements. Repeat with the other game busy on a separate adapter. Test CPU-limited scenes and games with additional swap chains separately.

For a source build, run both commands from the Amaterasu root. Use the same Windows x64 target and output directory as the release host. These commands assume the host uses the default `target` directory.

```powershell
cargo build --release --locked -p vibeshine-multiuser --bin amaterasu-seat
cargo build --release --locked --manifest-path sdk/host-runtime/Cargo.toml --target-dir target -p streaming-host-multiuser --example seat_pacing
```

The Windows packager places `amaterasu-seat.exe` beside the host and includes `examples/seat_pacing.dll` under `addons`. Update the host, helper and managed controller scripts together.

## Manual host startup

1. Use two active Windows sessions with separate presenting displays. For the optional Windows child launcher and remote driver requirements, see [supervised startup](#start-a-supervised-host).
2. Install the Vibeshine VHF driver for XInput or the signed [usbip-win2 driver](https://github.com/vadimgrn/usbip-win2/tree/55e1fa7f0c2157017b02dc1f3236e98169a535e4) matching v0.9.8.1 for DualSense emulation. The default Windows build includes the plugin. A custom build needs the `multiuser` Cargo feature.
3. Start the host from its installation directory in an elevated PowerShell in **each** desktop. Use a separate state database, base port and allowed Moonlight client address for each seat. For example, use 48089 and 48189 for two fresh configurations.

```powershell
$env:VIBESHINE_MULTIUSER = 'vhf'
$env:STREAMING_WEB_DIR = (Resolve-Path .\web).Path
$port = 48089
$peer = '192.0.2.10'  # Replace with the Moonlight client's IPv4 address.
$state = Join-Path $env:LOCALAPPDATA "Amaterasu\multiuser-$port"
New-Item -ItemType Directory -Force -Path $state | Out-Null
.\vibeshine-core.exe serve "$state\state.sqlite" --init-port $port $peer
```

4. Pair to each host using its printed HTTP port and enable controller access for the corresponding client. The port option only initializes a new configuration.
5. Configure the game executable as the application's main command. In `sdl` mode with controller access granted at launch, the host passes the SDL settings to that process and its children. The host keeps SDL settings out of preparation, detached commands and the system environment. Launching Desktop, resuming an existing game or sending a URI to an existing launcher cannot apply the settings to that game.
6. To return to the usual backend, stop the host, unset `VIBESHINE_MULTIUSER` or set it to `0`, then restart the host and game.

The plugin creates no USB audio endpoints and omits PCM haptics. Rumble returns to the originating slot. USB/IP also carries trigger effects and lightbar feedback. The persistent player-one option is suppressed. Pause, grant reset and disconnect retire the input worker and its attachments.

## Windows profiles and Steam

With `-ManagedRdp`, a console launch uses the signed-in user's standard profile, with that user's files, saves and running Steam client. Without it, managed launches use the paired client's standard Windows profile for game, preparation, rollback, detached and client action commands. The other modes start commands in the signed-in desktop's standard profile. This works independently of the controller grant. The host checks the local shell against the Windows session and account before launch. Keep Explorer running and UAC enabled. An unavailable profile fails that operation without running the command as the elevated host. Desktop streaming alone needs no new process.

For the signed-in desktop route, Task Scheduler must allow an interactive, standard-user PowerShell action under the same signed-in account. The host creates a temporary task without a password or trigger, targets its current session and removes the registration after startup. The host verifies the worker process ID, account, logon, integrity level and Windows session before releasing the local catalog command through a single-use local pipe. Managed workers enter the existing application job before starting the command. If a security product or policy blocks the executable or task, stop and have the build reviewed. Do not disable protection, grant new account rights or redirect the launch to the console.

For Steam games, use a synchronized Library entry or a direct command such as `steam.exe -applaunch 42` or `steam://rungameid/42`. The plugin uses the Steam executable registered in that Windows profile, including for a quoted Steam path. Keep shell command chains and explicit `-login` arguments out of the Steam command. The shared child launcher guards the standard sign-in entry. For separately managed desktops, turn off Steam auto-start on the joining profile. Manual clicks, scripts and game-specific bootstraps can still start Steam outside this policy. Prepare each profile for [Steam Offline Mode](https://help.steampowered.com/en/faqs/view/0E18-319B-E34B-B2C8) by remembering the login, updating the game and starting it online once.

| When a desktop starts Steam | What happens |
| --- | --- |
| Another desktop already has Steam in the same Windows profile, or its Windows profile is unknown | The joining launch stops before sending a command. Use a different Windows profile for an independent second client. |
| No Steam client is running on another desktop, or different Windows profiles have different remembered logins | Steam starts normally. The host leaves the user's existing mode preference alone. |
| Different Windows profiles use the same Steam login | The joining desktop starts Steam with [`-offlinemode`](https://steamcommunity.com/sharedfiles/filedetails/?id=2921972296). The first client keeps running. |
| Different Windows profiles have unknown remembered logins | The joining desktop requests Offline Mode and logs a warning. |
| A conflicting client is already open on the joining desktop | The host can hand another game to the original client or to the exact instance it started offline. Otherwise, exit Steam on the joining desktop and retry. The host never restarts a client to change its mode. |

The plugin serializes starts across hosts and checks live Windows processes against each profile's `AutoLoginUser`. A remembered login is an indication of the account Steam will select. Changing accounts or going online inside Steam is outside the host's control. The plugin neither writes Steam settings nor logs account names. A successful launch confirms process creation. Check the actual Offline Mode indicator in Steam, especially after an update or a sign-in prompt. Games that require online services may be unavailable.

### Verify the launch profiles

From an elevated PowerShell in each interactive Windows session, run the test below with a temporary directory writable by that desktop user. It checks the child processes' Windows integrity level and profile through preparation, game launch, a detached command and rollback.

```powershell
cargo test --locked --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-core --lib desktop_profile_applies_to_preparation_game_detached_and_rollback -- --ignored
```

Run `packaging/windows/tests/SteamStartup.ps1` on Windows to check restoration and competing edits with a disposable key. For a same-account child, record the console Steam PID and creation time before opening the child. Confirm that the same process survives sign-in, game launch, reconnect and sign-out. Verify the original startup value after one minute. Check a standalone game and a refused same-profile Steam bootstrap separately.

With separate Windows profiles, start the same remembered Steam login on both desktops through the Library. Confirm the joining client shows Offline Mode and the first stays connected. Launch a second title on the joining desktop, quit and reconnect the stream, and verify the other player's client remains untouched. Repeat with the launch order reversed and with two different remembered logins. Check simultaneous starts as well.

## Check two live sessions

### VHF and XInput

To test device assignment and removal alone, run `cargo test --locked --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-multiuser --lib windows::vhf::neutral_device_lifecycle -- --exact --ignored --nocapture` in elevated PowerShell on an idle desktop. This creates and removes three neutral controllers in sequence. It leaves the embedded controller alone and cannot establish which XInput slot a game uses.

Build the [live fixtures](../../sdk/host-runtime/crates/multiuser/src/tests/live.rs) before starting. Run the console test in elevated PowerShell, then create the RDP child and run its test within the 45-second console window.

```powershell
cargo test --locked --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-multiuser --lib --no-run
# Console
cargo test --locked --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-multiuser --lib tests::live::vhf_active_player -- --exact --ignored --nocapture
# Child
cargo test --locked --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-multiuser --lib tests::live::vhf_joining_player -- --exact --ignored --nocapture
```

Confirm the tests overlap. The console sends positive right-stick X values. The child sends negative values during two connections. Each process must see only its own changes on XInput 0 and no devices on slots 1–3. Check an ordinary game or XInput reader in both desktops through both unplug events. Verify the console keeps its slot and the child returns to an empty controller list.

### USB/IP and SDL

On clean desktops without other wired DualSense controllers, run the following tests from elevated PowerShell in the workspace root. The first test uses two real USB/IP imports in **one** desktop to check different stick values, rumble routing, unplug, reconnect and cleanup.

```powershell
cargo test --locked --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-multiuser --lib tests::live::two_real_imports_sdl -- --exact --ignored --nocapture
```

Next, run the two [live fixtures](../../sdk/host-runtime/crates/multiuser/src/tests/live.rs) in **different** interactive desktops. Build both first so that the runs overlap. Use a gamepad observer with the same SDL settings as the game.

```powershell
# Both desktops, before the test
cargo test --locked --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-multiuser --lib --no-run
# Desktop A
cargo test --locked --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-multiuser --lib tests::live::sdl_active_player -- --exact --ignored --nocapture
# Desktop B, while the first pad is moving
cargo test --locked --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-multiuser --lib tests::live::sdl_joining_player -- --exact --ignored --nocapture
```

A alternates raw left X between 133 and 134 about every 200 ms. B attaches four times at 122. During all four cycles the game in A should retain one controller, the same instance and player index zero, with continuous positive motion and no device changes. Send rumble from A only. Check the count in A and require zero in B. Check the timestamps and discard a run unless all four guest cycles occurred while the first game was polling. Windows may take several seconds to finish an unplug. Swap roles and repeat. These fixtures test HID and feedback. The game observer must check its own input and events.

Finally test the actual games with two streams. Move both sticks, press different buttons and send rumble independently. Repeat with simultaneous connection, pause, resume, RDP reconnect, permission withdrawal and one host exiting. Reject any combination that changes another player's slot, adds a phantom controller or delivers input or rumble to the wrong player.

### Separate device access diagnostic

To investigate Windows device visibility, build `cargo build --locked --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-multiuser --example multiuser-check`. Run `multiuser-check.exe` on both desktops at game privilege, then repeat with the other desktop's quoted HID path as the argument. It compares HID and Raw Input and checks read and write opens without sending reports. A sharing violation or missing device is inconclusive. SDL compatibility does not imply that this stricter diagnostic passes.

## What the plugin checks

The [driver attach request](https://github.com/vadimgrn/usbip-win2/blob/55e1fa7f0c2157017b02dc1f3236e98169a535e4/include/usbip/vhci.h) carries a location and serial. The plugin derives ownership from its process session. It matches the imported bus, loopback service, serial, port and USB IDs under the selected host controller. It scopes only that device and its HID child using [DEVPKEY_Device_SessionId](https://learn.microsoft.com/en-us/windows-hardware/drivers/install/devpkey-device-sessionid). It keeps reports neutral and suppresses feedback while assignment is pending, probes the HID interface in the selected mode, then verifies both session properties on every transfer.

Ambiguous identity, a conflicting session or lost ownership stops that attachment. Reconnect the controller to retry. The plugin never switches to VHF, changes the shared USB hub, detaches by a reusable port number or terminates the stream. The SDK worker closes its connection and cancels retries for its exact location. Keyboard and pointer paths continue normally.

Windows can publish a device before assignment finishes. On Windows 11 Home build 26300 with usbip-win2 0.9.8.1, SDL 3.4.12 and the SDL2 compatibility library kept the active desktop's pad at player one during four synthetic joins and removals. The other pad used a service-session fixture. Two simultaneous interactive desktops and individual games still need qualification. See [transport and lifecycle tests](../../sdk/host-runtime/crates/multiuser/src/tests.rs) and [driver ABI notice](../../sdk/host-runtime/crates/multiuser/NOTICES.txt).
## Feature Parity Additions (Vibepollo / Vibeshine / Sunshine)

Alongside the bug fixes in `Nonary/Streaming-SDK#7`, the Windows host supervisor and dashboard (`v8`) add the following user-facing features shared between console and persistent RDP multi-seat sessions:

1. **Native Windows Real-Time Hardware Metrics (`admin/telemetry_windows.rs` + Dashboard `GET /api/telemetry`)**
   - Live CPU %, RAM used/total/%, active network adapter speed and RX/TX bps (`GetIfTable2`), DXGI GPU enumeration, and optional dynamic `nvml.dll` GPU temperature, utilization, encoder utilization, and VRAM usage.
   - Powers both Amaterasu's built-in Stats page and the MultiSeat dashboard telemetry bar, plus a dual-host reachability strip (console host + seat host).
2. **Automatic Virtual Audio Sink Switching & Host Speaker Auto-Mute (`wasapi/routing.rs`)**
   - Uses COM `IPolicyConfig::SetDefaultEndpoint` (with `IPolicyConfigVista` fallback) to route console playback to a configured `virtual_sink` (by friendly name or WASAPI ID) when `localAudioPlayMode == 0`, restoring the previous speakers on disconnect via RAII. Safely skipped inside isolated RDP seats.
3. **Keep-Awake Guard During Active Streams (`media/keep_awake.rs`)**
   - Thread-scoped `SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED)` prevents Windows sleep, display-off, and screensaver activation while streaming, cleared to `ES_CONTINUOUS` on teardown.
4. **Host End-Stream Hotkey (`windows_recovery.rs`)**
   - Wires `end_stream_hotkey` and `end_stream_hotkey_modifiers` (e.g., `Ctrl+Alt+Shift+Q`) across both console and multi-seat RDP sessions via `END_STREAM_ID = 2` alongside display recovery (`ID = 1`).
5. **Gamepad-to-Mouse Emulation & Keyboard Remapping (`input_features.rs`)**
   - Wires `back_button_timeout` (hold Back/Select to toggle Mouse Mode: left stick cursor with deadzone + quadratic curve, right stick scroll, A/RB left click, B/LB right click, X middle click; releases held buttons on exit), `key_rightalt_to_key_win`, and custom VK `keybindings`.
6. **Flexible RTSP `SETUP` & Clean `404 Not Found` (`negotiation.rs`, `rtsp.rs`, `rtsp_framing.rs`)**
   - Accepts `audio`, `video`, and `control` `SETUP` requests in any order and responds `404 Not Found` to unknown optional targets (such as `streamid=mic/0/0` from mobile forks) without breaking negotiation.
7. **MultiSeat Dashboard v8 Controls**
   - One-click resolution/scaling presets (`2532x1170@200%`, `2560x1600@200%`, `1080p@100%`, `1440p@150%`, `4K@200%`), live console audio mute toggle (`POST /api/audio-mute`), on-demand Touch Keyboard launch in the seat session (`POST /api/launch-osk`), and one-click console display restore (`POST /api/restore-console-display`).
## AlkaidLab/foundation-sunshine Feature Parity (v15 / Dashboard v9)

In addition to the Vibepollo/Vibeshine features above, the following features ported from [`AlkaidLab/foundation-sunshine`](https://github.com/AlkaidLab/foundation-sunshine) are implemented in `Nonary/Streaming-SDK#7` and the Windows MultiSeat host dashboard (`v9`):

1. **Dynamic Live Bitrate Control (`0x5506`)**: Adjusts encoder bitrate mid-stream without disconnecting (`moonlight/dynamic_params.rs`), obeying `max_bitrate` and echoing a reliable `0x5506` acknowledgement.
2. **Cemuhook DSU Motion Server (`UDP :26760`)**: Pure-Rust Cemuhook v1001 server (`moonlight/dsu_server.rs`) forwarding live controller gyro and accelerometer data to emulators (configurable via `dsu_server_enable` and `dsu_server_port`).
3. **Stream Event Webhooks (`webhook.rs`)**: Non-blocking HTTP/HTTPS JSON POST notifications for stream start/end events (`webhook_enabled`, `webhook_url`, `webhook_timeout_ms`).
4. **ENet `ping_timeout` Control Timeout Parity**: Wires the existing `ping_timeout` setting onto the ENet control peer (`idle_timeout_ms`), matching Foundation Sunshine `#1837`.
5. **Multi-Store Windows Game Scanner (`GET /api/apps/scan`)**: Auto-discovers Xbox/GamePass (`MicrosoftGame.config`), Epic Games (`.item`), and GOG Galaxy (registry) titles alongside Steam.
6. **MultiSeat Dashboard v9 (Health Doctor + Away Mode + Game Scanner)**: Adds `GET /api/doctor` (7 host health checks covering dual-host listeners, clickable UAC policy, VHF gamepad, RDP hook/DWM Hz, audio isolation, NVML GPU, and DSU port), `POST /api/away-mode` (screen-off streaming via `SC_MONITORPOWER` without sleeping + instant wake), and `GET /api/scan-games`.
