# Amaterasu for macOS

This local build includes the host, web console, signed MacUSBIP client
and optional StreamingHaptics driver. FFmpeg and Opus are runtime
prerequisites. See `Contents/Resources/HostLibraries.txt` for the host's
linked libraries. Opus loads separately from Homebrew.

1. Open Amaterasu in the signed-in Mac desktop. Enter the IPv4 address of
   each viewer you allow, separated by spaces. A blank field allows only
   local connections.
2. Use **Allow Screen Recording** to enable desktop and system audio
   streaming. Follow the macOS prompt to reopen the app if required.
   For keyboard or pointer input grant Accessibility separately.
3. Click **Start Host**, then **Open Console**. Set up the administrator,
   pair the viewer there, and grant controller input to trusted viewers.
   The host stores state in `~/Library/Application Support/Amaterasu`
   and the login Keychain. Closing the window stops the host.
4. The bundled USB/IP receiver handles virtual gamepads automatically.
   Under **Devices → Controller**, select Automatic or choose Xbox One,
   Xbox Series, DualShock 4, DualSense, Switch Pro or Steam Controller.
   Automatic uses the client family. Xbox defaults to Series, PlayStation
   to DualSense. An explicit application setting overrides this choice.
   SDL games get Xbox rumble by default. For games that require Apple's
   framework, enable **Use Apple GameController for Xbox** and reconnect.
   Rumble may be unavailable with that setting. Native gyro is available
   on DualShock 4, DualSense, Switch Pro and Steam Controller profiles
   when the viewer supplies motion.
   See `Contents/Resources/Controllers/notices` for the third-party notices.
   Physical USB device forwarding is separate and off by default.

## Optional waveform haptics

To add the four-channel DualSense output, close active streams first.
In Terminal set the path to your copy of the application and run

```sh
app="/Applications/Amaterasu.app"
controller="$app/Contents/Resources/Controllers"
bash "$controller/manage.sh" check "$controller"
bash "$controller/manage.sh" install "$controller"
```

Installation and removal require administrator approval and briefly
restart CoreAudio. The driver is system-wide. Keep the app that installed
it. To remove it before upgrading or deleting that app run

```sh
bash "$controller/manage.sh" remove "$controller"
```

The Mac keeps its current speakers. Games that support waveform haptics
can direct a separate four-channel stream to **DualSense Wireless Controller**.
Only the rear pair carries actuator signals. Without the optional driver,
controller input and other supported feedback remain available.
