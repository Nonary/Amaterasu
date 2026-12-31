Amaterasu for Windows x64

Extract this entire folder to a short, trusted path such as C:\Amaterasu. Run Amaterasu.cmd as
administrator in the desktop session you want to stream. Open the HTTPS
console address printed in the terminal and create the administrator account.
Press Ctrl+C to stop the host.

The launcher uses %LOCALAPPDATA%\Amaterasu\state.sqlite. With no arguments
it listens on loopback only. To allow a Moonlight client on your LAN, open
an elevated Command Prompt in this folder and supply its IPv4 address, e.g.

    Amaterasu.cmd 192.168.1.42

Use the actual client's address. Check the printed ports if another host
is running. Optional driver status is available with

    vibeshine-core.exe drivers check

Signed updates

Open Plugins > Core module updates. Amaterasu host shows the signed release
and pending changes. When all streams are idle, restart to try the staged
release. The launcher restores the previous selection if startup fails.
Run these commands in an elevated prompt in this directory.

    vibeshine-core.exe modules status
    vibeshine-core.exe modules list
    vibeshine-core.exe modules updater status

The administrator can set AMATERASU_RELEASE_FEED to a trusted HTTPS or local
release directory. An adjacent updates directory overrides the default
public Windows x64 host feed. Keep the signed folder and launcher together.
See docs/package-updates.md for staging, rollback and provider channels.

For Sunshine virtual displays, install the optional display service once
from an elevated Windows PowerShell in the extracted folder.

    .\Install-DisplayService.ps1

The service starts automatically with Windows. Run the host elevated in
the desktop session. To uninstall, stop virtual streams first and run

    .\Install-DisplayService.ps1 -Remove

Physical monitors work without this service. See docs/web-console.md.

Multiseat preview
For optional GPU budgeting, see "Player GPU budget" in docs/multiuser.md.
The supplied addons\AmaterasuSeat.addon64 requires a compatible x64 game
and ReShade with full add-on support. Multiuser mode leaves global frame
limiter profiles alone. The pacing check does not start or modify a game.

Read docs/multiuser.md before starting the second seat. From elevated
Windows PowerShell, replace the example Moonlight client address and run

    .\Start-Multiuser.ps1 -Peer 192.0.2.11 -Port 48189 -Check

On the active console, Start-Multiuser.ps1 defaults to managed profiles.
The first application launch creates a standard local account for the paired
client. Keep Amaterasu-Worker.ps1 beside the host. Pair the console once.
On a host already configured for simultaneous remote and console desktops,
add -ManagedRdp for a separate Windows desktop over the same pairing.
Console launches then open as the signed-in user, with their files and saves.
Review existing pairings first. Devices > Multiseat > Isolated Windows account
opens games in the console user's profile by default, including files and saves.
The device's service account signs in to the desktop. For another signed-out
local user with Remote Desktop access, run .\Set-MultiseatAccount.ps1 -UserName NAME
as the console owner in elevated Windows PowerShell, then save NAME on the
device. Use -Remove to forget the password. Use @paired for a previously
bound private account. End the previous session before switching users.
A single-session host can disconnect the console. Save work before leaving
the isolated desktop. The host signs it out after two minutes disconnected.
On a host with the dedicated Sunshine-Idd listener, add
-ManagedRemoteDisplay to -ManagedRdp for remote display control and HDR.
Add -ManagedVhf for native controllers through the Vibeshine VHF driver.
Use a DualShock 4 compatible game on the console and an Xbox Series
compatible game on the isolated desktop. No game-local DLL is required.
For a handheld use -ConsoleGamepad with the exact HID instance as described
in docs/multiuser.md. The built-in controller retains its console slot.
Without -ManagedVhf each compatible x64 application uses a session-local pad.
Use the matching SessionXInput runtime as described in docs/multiuser.md.
Use separate device identities for independent player accounts.
Use -PlayerName to retain an explicit local account and fixed game listener.
See docs/multiuser.md for the private gamepad driver and compatible games.

Use -Mode vhf on both hosts for XInput with the Vibeshine VHF driver.
Start with slot 0 free and connect the console pad before opening the child.
Omit -Check to run the host in this desktop. Add -Child on an eligible
console to open a Windows child desktop. The launcher uses your current
Windows account. Keep the child launcher open to reuse the Windows sign-in
across streams. In Windows PowerShell 5.1, add -AutomaticSignInOnly to stop
if Windows needs a credential dialog. For RDP error 2055 see docs/multiuser.md.
Close the child window to disconnect, or sign out in the
child to end that desktop. The normal Microsoft RDP display has no Sunshine
HDR controls. The signed remote display driver and a compatible Windows
RDS provider are separate prerequisites for Sunshine remote HDR.
