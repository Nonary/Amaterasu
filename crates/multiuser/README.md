# multiuser

## Private XInput on one Windows desktop

Use separate local Windows users, a trusted installed Tsuki Private Gamepad UMDF package and a game distribution built with the matching private x64 runtime. Source for both is in libvirtualgamepad's `private-xinput` directory. The package builder generates separate export tables for XInput 1.1/1.2, 1.3, 1.4 and 9.1.0, including the SDK ordinals used by 1.4 games. Ordinary Windows XInput continues to report the physical controller. Do not overwrite an installed game, a vendor runtime or Windows libraries. System-only loaders, protected games, Steam Input and other controller APIs are outside this mode.

1. Run the two commands below in separate elevated Windows PowerShell consoles, from the package directory. Replace the example IP and local user names. Verify driver readiness with `-Check`. Each host has its own state and pairing.
2. From the second standard user's interactive PowerShell on the same desktop, run the listener shown below once for each approved game. It accepts launch and close requests from the named desktop user in the local session. The fixed program and working directory stay with the player. No password, path or command line is sent over the pipe. Keep this process open. The listener must be ready before the virtual display is created.
3. Configure the profile host to use a per-client extended virtual display. Keep the first host on its existing physical desktop. On both hosts select Desktop Duplication (`capture=ddx`) before streaming. Windows may briefly interrupt capture when it adds or removes a display. Use matching application IDs and names in both libraries. Set the second library's game command to the final line below with an absolute path to the packaged script. Request the isolated seat using Tsuki's existing Multiseat setting.
4. Use an approved local script execution policy in each account. Both launcher ends must be unelevated. The opt-in profile endpoint represents a separate user and display in the same session. Its desktop, focus, audio and keyboard or mouse input are still shared. Avoid running desktop programs that rely on exclusive focus.

```powershell
.\Start-Multiuser.ps1 -Peer 192.0.2.10 -Port 48089 -Mode xinput
.\Start-Multiuser.ps1 -Peer 192.0.2.10 -Port 48189 -Mode xinput -PlayerName PlayerTwo

# Local listener running as PlayerTwo
.\Start-ProfileGame.ps1 -PlayerName PlayerTwo -DesktopUser PlayerOne -Game Shooter -Program 'C:\Games\Shooter\shooter.exe' -NewDisplay

# Application command on the profile host
powershell.exe -NoProfile -NonInteractive -WindowStyle Hidden -File "C:\Games\Amaterasu\Start-ProfileGame.ps1" -PlayerName PlayerTwo -Game Shooter
```

With `-NewDisplay`, the listener requires exactly one new extended, non-primary display since startup. It follows only the launched game's main window until exit or disconnect. It fits borderless windows to the display and keeps decorated windows inside its work area. It skips minimized windows and checks for a replacement main window. A game that explicitly restores its window on the primary display can appear there briefly before the listener receives the location event and corrects it. This mode cannot force an exclusive fullscreen game to choose a particular graphics output. Omit the switch for games that manage their own output.

Use a direct game executable whose lifetime follows the game. The profile worker requests normal closure when its client exits. If the game refuses, it waits for the player to close that game before accepting another launch.

### HDR and high refresh on the extended display

On the profile host, select `virtual_display_mode=per_client`, `virtual_display_layout=extended`, `dd_refresh_rate_option=auto` and `dd_hdr_option=auto`. For PyroWave, enable `pyrowave=true` and set `VIBESHINE_PYROWAVE_LIBRARY` in that host's environment to the absolute path of the trusted encoder DLL before starting it. Keep the library in a location protected from modification by other users.

On a Tsuki client with an HDR-capable output, request both the video profile and the mode. For example, use `--profile=pyrowave10-hdr --mode=1280x720x120 --bitrate=60000` for the game stream. A 120 Hz mode alone does not request HDR. Check the display's active refresh rate and HDR state, the negotiated stream format, and the client's delivered frame rate separately. Capture, encoding, network and decoding can all limit frame delivery.

The SDK application hook reserves a neutral account-bound controller before game launch. Desktop without an application acquires it on the first controller event. Only client slot zero is used. State and motor feedback travel through the existing SDK input and feedback hooks. Pause neutralizes the pad, resume can reuse the application's reservation and closing the application releases the handle. A failed attachment leaves the private pad disconnected. It cannot switch the stream to shared devices. Only the local launcher configures the Windows identity. Two hosts configured for the same user cannot own independent pads.
