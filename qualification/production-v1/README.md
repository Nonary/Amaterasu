# Frozen production host

The production executables use the v1 bootstrap sources with the SHA-256 of [root.json](root.json) embedded at build time. [pins.json](pins.json) identifies the two retained executables, root and source inventory. A signing change goes through the root rotation protocol. Never regenerate a trust anchor to refresh a release, replace these programs during a trial, or publish this proof as a customer build.

The historical test executables have separate pins and authorities. The [Windows and Linux x64 packagers](../../docs/frozen-shell.md) use the pinned production executables. These trials use a private installation of the frozen shell with a signed entry, native providers, web assets and pairing policy. Its compatibility check uses a separate linked program outside the package. That program creates and reopens the test profile. It does not serve requests for the signed entry.

## Signing

GitHub environments named `production-v1-{root,native,console,pairing,release}` accept deployments only from `main`, without a separate approval step. Root signs trust transitions, release signs complete selections, and the other three roles endorse only the artifact scopes in the root. The release environment includes a separate successor. The [identity proof](../../.github/workflows/production-signers.yml) signs an unpredictable non-release challenge without checking out project code. It never publishes keys or packages.

Keep the original seed, offers and recovery credentials private. The [release producer](../frozen-v1/packaging/modules/release.py) verifies signatures and native import closure. Its release envelopes expire in 30 days. Use `refresh` for a retained seed and its existing authority, preserving the sequence and module endorsements. Use `rotate` with both root quorums and reauthorize the exact working generation before changing the release authority. Persist the successor for future offers. Do not reuse the qualification sequence numbers on an already updated installation.

For an expired installer envelope with a still-valid trust root, work in a new private directory and use the release authority. Here `$base` is the previous package and `$exe` is its pinned launcher filename. The producer verifies the existing signatures and checks the complete result before use.

```sh
producer=qualification/frozen-v1/packaging/modules/release.py
seed=signed/vibeshine-core
python3 -B "$producer" --key "release=$release_key" --output "$work/refresh" refresh "$base/$seed"
python3 -B "$producer" --output "$work/base/$seed" seed "$base/$seed" "$work/refresh/release.json"
cp "$base/$exe" "$work/base/$exe"
python3 -B packaging/frozen.py "$platform" "$work/base" verify
```

Use the verified `$work/base` with a [fresh feed sequence](../../docs/frozen-shell.md#keep-a-release-available) for distribution.

## Native delivery

Build a new provider in a private staging tree with the same target, compiler, flags and locked external dependencies. The [Linux builder](../host-entry/build_linux.py) creates release dylibs with local runtime paths. The [Windows staging helper](stage_windows.py) adds the Windows-only shared crates and explicit Opus import. Use the x86_64 Windows GNU target, matching MinGW runtime, shared SQLite and AWS-LC, and FFmpeg import libraries matching the distributed DLLs. Run [collect_windows.py](collect_windows.py) with the build root, MinGW runtime directory, Rust target library directory and FFmpeg/Opus directory. Confirm the full import graph before endorsing any changed library. A native provider runs with full host authority.

`AMATERASU_RELEASE_FEED` names an absolute local directory. `modules check`, `update` and `rollback` use the installed verifier. The current product entry also accepts an HTTPS directory. Without an override or provider, an adjacent `updates` directory takes precedence over the platform’s public feed. An optional `AMATERASU_RELEASE_PROVIDER` selects a signed native library by exact ID for feed lookup. The entry requires the native publisher, native grant and a supported `release-source` major. The [sample provider](stable.c) exports v1 and, with `-DDUAL`, v2. The caller supplies a 64-byte buffer and capacity. V2 prepends a platform code of 1 for Linux, 2 for Windows or 0 otherwise. The return is a byte count for one lowercase ASCII, digit or hyphen component. Pointers expire on return. The verifier still authenticates the entire selection. Removing a provider requires clearing its optional selection to return to the default directory.

## Run locally

From the host repository, run `python3 -B qualification/production-v1/verify.py "$PRIVATE_ROOT"` first. The root contains `linux/` and `windows/` packages, `offers/<platform>/`, original web assets under `original-dist/`, and independent test clients under `client/<platform>/`. Build the linked compatibility binaries and console as in [host-entry](../host-entry/README.md). Keep the private input archive and toolchains outside the repository.

On Linux run `bash qualification/production-v1/trial.sh "$PRIVATE_ROOT" MODE` in each mode. The launcher uses a fresh isolated namespace for every run. Windows uses the same Python drivers inside a separate private directory with the pinned package at `package/`, offers at `offers/`, and original and updated web assets at `dist/` and `next-dist/`. Use the layout in [windows-fixture.sh](../host-entry/windows-fixture.sh) for the compatibility executable, support libraries, test scripts and console helper. Supply the real signed package and the independent receiver and decoder tools in `client/`. No signing authority is required on the test machine.

| Mode | Observable requirement |
| --- | --- |
| `package_trial` | Start with the previous installation and its console in `original-dist/`. Supply a signed `offers/linux/runtime/` and a subsequent `offers/linux/console/` for the authenticated update and rollback trial. Build the new console in `web/dist/`. For the older pairing fixture, supply `policy/` instead of `console/`. Both trials reject a damaged object and replay, stream through the transitions and reopen the same profile. |
| `installed` | Validate mappings, client identity, administrator and settings. Reject missing, altered, unsigned and unauthorized offers. Fail a first start, recover, activate an 85-byte capacity change, roll back, rotate and reactivate. With the media clients, stream before and after individual encoder and input changes. |
| `feed_test` | Introduce a new feed provider, run the old consumer with the dual provider and the new consumer with the old provider, then select v2 and remove the provider with metadata alone. |
| `interruption` | Supply fresh rejection fixtures in `reject/<platform>/`. Stop staging after files exist. Verify the old selection, automatic draft cleanup and successful restaging. |
| `integrate_test` | Reject an incompatible session-plan contract. Update the nine named components together, stream, roll back and independently exercise the selected input decoder on both systems. |

The integrated change carries the updated session data layouts through the SDK, ABI, audio and core modules, and changes review data in plugins and core. The update client, entry, runtime and UI supply the feed and consent changes. This larger offer combines several changes. It does not establish that nine components are required for every edit. The single-module trials measure the compatible cases separately.

On Windows the tests require an administrator, a private ordinary database and a real machine vault. Keep a record of the trial directory. After a disruption, verify the saved locator, public certificate fingerprint and host ID before removing only that profile's two records. A test signed out of the desktop cannot certify interactive streaming or the installer. Do not use a successful loopback test to clear an outstanding driver crash.

### Windows image paths

Use the current `windows_native.py` and `windows_layout.py` together when assembling a trial. The native runner creates a fresh `ama-…` folder directly under the Windows user profile. Before starting a host it checks the seed and offers against the full NT device path, including `generations`, both 64-character digests and the DLL name. If the 255 UTF-16 unit budget is exceeded, use a shorter local profile. Do not bypass the check with a drive alias or by changing a signed filename.

On AllyTwo (Radeon 890M, driver 32.0.32015.7029), two signed-in launches bug checked in `amdkmdag.sys+0x1175` during image loading. The stacks contained different DLL names but both paths measured 280 units. The short trial layout measures 248 for the same files. The budget is a precaution, not a proven driver limit. It applies to qualification, not arbitrary installations of the frozen executable.

A signed-in crash regression on December 30, 2026 loaded both DLLs and verified 36 images at baseline, update, rollback, input update and final rollback without a reboot. The loopback receiver decoded 66/66 frames both after the integrated update and after rollback. The private host ran over SSH while the desktop was signed in, not as a desktop capture session. The incompatible-interface fixture had expired, so the separate regression checked its rejection for expiry instead. Full integration qualification still requires a fresh incompatible offer; do not relax the normal test.
