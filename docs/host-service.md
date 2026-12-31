# Host startup and sign-in support

Amaterasu builds the SDK's optional `host-service` feature into both native
and signed entry points. Building without it leaves foreground hosting
available. Registration is separate. Tsuki requires no local host service.

## Portable use

On Windows extract the ZIP and run `Amaterasu.cmd` from an elevated desktop.
The ordinary host needs no installed Amaterasu service. Machine-protected
state still requires administrator access. The optional virtual display
driver and its service are separate.

On Linux run the staged `amaterasu-portable` beside the complete `frozen/`
directory. It uses the current X11 desktop, or set
`AMATERASU_DESKTOP_SOURCE=pipewire:SERIAL` for an already shared PipeWire
video source. Use the node's object serial. The launcher does not request
a Wayland portal grant. Pass a client IPv4 address to allow LAN streaming.
The equivalent native command for an X11 desktop is

```sh
vibeshine-core serve --portable "$HOME/.amaterasu-portable" --desktop-source x11
```

The launcher defaults to `$XDG_STATE_HOME/amaterasu-portable` or
`~/.local/state/amaterasu-portable`. Override with an absolute
`AMATERASU_PORTABLE_STATE` directory. Its parent must be trusted. Keep the
directory private (0700) and both databases private (0600). Processes with
your UID have access. Back up the entire directory together. This profile
has its own pairing identity. It never replaces an installed host profile.

Desktop video requires GStreamer with the selected source, conversion,
scaling and rate plugins, a GBM-capable render node and an available encoder.
Input requires permission to use uinput. The managed Virtual Screen route
still needs its own driver and brokers.

## Installed Windows host

From elevated Windows PowerShell in the installed Program Files directory,
run `./HostService.ps1` for signed-in startup or
`./HostService.ps1 -BootListener` to add discovery before login. Close any
running host first. The service uses a new machine profile under
`%ProgramData%\AmaterasuHost`. Enroll the administrator and clients on the
owner's desktop. The interactive task starts as that account at logon.
No account password is stored. Discovery alone cannot stream Winlogon.
The Windows adapter does not provide a secure desktop video or input worker.

Use `./HostService.ps1 -Remove` before removing or replacing the installation.
Removal keeps the profile. The portable ZIP never registers this service.

## Experimental Linux sign-in display

The optional adapter targets **LightDM with an X11 greeter on seat0**
followed by a Plasma Wayland session. Plasma Login Manager, SDDM and GDM
are outside this adapter. Do not enable the adapter on a different display
manager. Use a test system with a local recovery path. Live sign-in and
streaming have not been qualified.

Start with the [installed host and state broker](web-console.md#persistent-linux-service)
and pair Tsuki normally. Choose one client with desktop and input access.
Find its 64-digit certificate fingerprint in the `uuid` field of the
authenticated `GET /api/clients/list` response. Keep the host profile,
the desktop publisher and lingering enabled. The greeter needs GStreamer
ximagesrc. The host also needs rawvideoparse and the desktop video and input
dependencies listed above.

1. Create a root-owned `/etc/amaterasu/greeter.conf` readable by both
   accounts. Replace all three placeholders with local values. Use two
   distinct unprivileged numeric UIDs.
   ```ini
   HOST_UID=<streaming account UID>
   GREETER_UID=<LightDM greeter UID>
   CLIENT_SHA256=<paired Tsuki certificate SHA-256>
   ```
2. Configure LightDM's seat0 `greeter-wrapper` to use
   `/usr/local/libexec/vibeshine2/amaterasu-lightdm`. Preserve any
   existing wrapper integration. The publisher runs as the greeter and
   accepts only the configured host UID. Its video output is 1280×720 SDR
   at 30 fps. The application does not receive X11 login credentials.
3. While idle, replace the ordinary user unit with
   `vibeshine2-greeter.service` in the host account's user manager.
   The units conflict and must not both be enabled. The new supervisor
   runs only discovery until it sees an active greeter or published
   desktop. Its greeter instance accepts only the enrolled paired client
   for Desktop. Management and additional pairing remain closed.
4. On the next normal greeter start, choose Desktop in Tsuki. After sign-in,
   reconnect to the ordinary host. The handoff restarts the listener with
   the same identity. It does not preserve a running stream across login.

To roll back, disable the greeter unit, restore the previous LightDM wrapper
configuration, and re-enable the ordinary core unit. Keep both databases.
