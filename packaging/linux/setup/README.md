# Amaterasu Linux desktop setup

Setup uses the shared evergreen installer in Streaming-SDK/modules/updates/linux. Building it also needs the .NET 10 SDK, clang, Rust, static libc and the pinned runtime tree prepared with the SDK setup README. Use its compact library recipe to prepare `$compact_libs`. Use `--check-updates` to check GitHub without installing or `--bundled` for offline setup. Select Stable or Pre-Release with `--channel`. Beta bundles require Pre-Release.

Only the frozen build is eligible for distribution. The package version and beta status come from Windows setup Product.json. A development preview can check online but cannot be offered as an update. Publish the verified `AmaterasuSetup.run` in an immutable Nonary/Amaterasu release. Increase the numeric version for each release. See the SDK setup README for the complete asset requirements.

Use the foreground portable host on an interactive X11 or Wayland desktop. Its private profile lives in `$XDG_STATE_HOME/amaterasu-portable`, defaulting to `~/.local/state/amaterasu-portable`. The launcher isolates frozen generations under amaterasu-desktop. Always-on hosting, pre-login, Virtual Screen provisioning, input permissions and system brokers are outside this desktop package. See docs/host-service.md and docs/web-console.md for those paths.

Build a new signed Linux selection with portable desktop support using docs/frozen-shell.md. Point the builder at the directory containing the frozen launcher and signed directory. The existing production pin, signature and socket checks run before packaging. The additional byte check rejects known old selections and is only a prefilter. Always run the startup and capture tests.

```sh
python3 -B packaging/linux/setup/build.py --sdk "$tooling" --runtime-usr "$runtime_usr" --compact-libs "$compact_libs" \
  --frozen "$dest/usr/local/libexec/vibeshine2/frozen" AmaterasuSetup.run
./AmaterasuSetup.run --check
python3 -B packaging/linux/setup/test_portal.py
```

For a private preview only, build the linked vibeshine-host release binary and build the web console with npm. Substitute `--development "$release/vibeshine-core" --web "$web/dist"` for the frozen option. The preview skips the frozen distribution and its update chain. Never publish it as a verified host. The setup version follows Product.json. The development core separately reports its Cargo version.

The runtime supplies GTK, Python bindings, PipeWire client tools, GStreamer and the X11 and PipeWire capture plugins. The host needs Bubblewrap user namespaces and a working desktop session. The launcher asks the OpenURI portal to open the console and can fall back to xdg-open. The console link remains visible. On Wayland the portal must grant a screen that pw-dump can resolve to an object serial. The host uses only that selection. Verify portal consent, capture, encoding, audio, /dev/uinput access and playback on each target desktop. No screen or input permissions are changed by setup.

The renderer uses the Windows landscape.jpg and mark.png. The view stays fixed across setup pages. The petals sample color and texture directly from three flowers in the painting and turn as they drift. Mist moves along the foothills and a small flock occasionally crosses the sun. All layers share one clock. Reduced motion keeps the painting still. The renderer caches the background at the current size and display scale.
