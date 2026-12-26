# Multiuser provider

This experimental Windows plugin links through the host distribution's optional `multiuser` feature. Its [target and resource registration](src/lib.rs) uses the [linked SDK contract](../../sdk/launch-targets.md). The host distribution selects the controller implementation using `VIBESHINE_MULTIUSER`. Unset or `0` leaves the ordinary host in place. The opt-in modes are `vhf`, `sdl` and `1` for exclusive HID probing. Driver provisioning, desktop creation and installer packaging are separate operator concerns.

Each desktop must already have a host with independent state, pairing and permissions. The plugin resolves its own local role. Tsuki's linked Multiseat module is disabled by default. It offers console and isolated choices from the console library when enabled. The isolated port defaults to 48189. Both libraries need matching IDs, titles and unique game UUIDs. A saved default belongs to the source PC. The isolated host owns its session and quit controls.

A focused launch requires client audio and foreground input. Verified capture alone cannot guarantee silence at the host. Controller visibility, Steam handoff, workload attribution and actual audio and display isolation still need separate Windows acceptance. Linux contract tests only exercise the platform-independent paths.
