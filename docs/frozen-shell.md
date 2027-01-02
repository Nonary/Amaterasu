# Signed host releases

The Windows and Linux x64 packages use one pinned v1 executable per platform. It authenticates a complete selection, keeps each process on its own files and supervises the next start. The product entry, SDK runtime, updater, native providers and console are selected modules. The [operator guide](package-updates.md#core-modules) covers checking, installing and rolling back an offer.

The frozen contract covers the host process. A change to the bootstrap protocol or loader itself still requires a launcher migration. Drivers, privileged services, desktop launchers and optional external codec dependencies are packaged separately. Ordinary Cargo builds of `vibeshine-host` are linked development and compatibility tools.

## Upgrade a previously used desktop

Setup replaces the bundled files. An existing generation journal still controls what runs. On the next desktop start, the Linux launcher and the Windows host launcher offer the installed bundle to the pinned verifier when its sequence is above the journal floor and there is no pending trial. Windows Always-on provisioning also uses this check. A read-only desktop cannot change machine state. Setup checks and version queries alone do not activate a trial.

Start the host and confirm the running sequence under **Core module updates** after readiness. A rejected trial keeps the last working generation. A rollback or cancelled trial keeps the sequence floor, so relaunching cannot silently select the same bundle again. Publish a higher signed sequence for the next correction.

## Prepare a release

Start with the previous authenticated package for the same architecture and authority. It contains the retained executable and `signed/vibeshine-core/{root.json,release.json,objects/}`, plus `roots.json` after rotation. The production [pin inventory](../qualification/production-v1/pins.json) is checked before assembly. Git contains public pins and the [reference source](../qualification/frozen-v1), without the executables or private keys. Preserve the previous package and keep keys outside both input and output directories.

Use Python 3.12 or later with cryptography 41 or later, binutils for Linux and LLVM's `llvm-readobj` for Windows. Use the locked dependencies and the [qualified toolchains](../qualification/production-v1/README.md#native-delivery). Commands below run from the Amaterasu checkout. Use `linux` or `windows` for `$platform` and absolute paths outside the checkout for build and release directories. Check the current package first.

```sh
python3 -B packaging/frozen.py "$platform" "$base" verify
```

For an independent UI update, build the console and endorse it with the console and release authorities. Use a fresh sequence above the highest issued for the platform, including failed and rolled-back offers. Repeat `--key` as required by the current quorum.

```sh
npm ci --prefix web
npm run build --prefix web
python3 -B packaging/frozen.py "$platform" "$base" compose "$out" \
  --sequence "$sequence" --web web/dist \
  --key "console=$console_key" --key "release=$release_key"
```

For pairing capacity alone, use `--policy updates/host.pairing-policy.json` and `--key "pairing=$pairing_key"` in place of the web arguments. The selected SDK validates the policy. Neither data update requires a Rust build.

For native changes, build only the loadable image. Linux requires patchelf. The Windows cross-build uses the GNU toolchain on Linux, Rust nightly 2026-08-20, `MINGW_ROOT`, `WINDOWS_SYSROOT` and `WINDOWS_MEDIA` as described in [build-host](../packaging/build-host). Pre-fetch locked dependencies before using the offline build.

```sh
bash packaging/build-host "$platform" "$work" --image-only
python3 -B packaging/frozen.py "$platform" "$base" compose "$out" \
  --sequence "$sequence" --image "$work/image" --only host.encode \
  --key "native=$native_key" --key "release=$release_key"
```

Use `--only` for a compatible existing library. Repeat it for a small group or omit it for the complete native build. A compiler, dependency, ABI or interface change can require coordinated replacements. Inspect the reported IDs and test the mixed selection. Import checks alone cannot verify Rust data layouts. The runtime invokes providers and retains ownership of permissions and resources. Native modules run with host privileges.

## Deliver an update or a fresh installation

The producer emits `$out/offer` with the full signed selection and only the changed objects. Supply this directory to installations on the exact base. For clients skipping releases, serve all objects from `$out/$platform/signed/vibeshine-core`. The updater fetches only the ones it lacks. For an HTTPS repository, put content at `objects/<sha256>` before making `release.json` visible. Never mix the two platforms in one directory. Test a new offer in isolation before distribution.

On Linux, ship the [Virtual Screen installer](linux-vkms.md#install-the-capture-broker) alongside native releases for hosts using capture. The full helper build needs curl, patch and a C++20 compiler. To build offline, set `VIBESHINE_VKMS_ARCHIVE` to the pinned libvirtualdisplay tarball. Its digest is checked before extraction.

For a fresh install use `$out/$platform`. Build helpers by running `bash packaging/build-host "$platform" "$work"` without `--image-only` in a new directory. Use the matching packager.

```sh
python3 -B packaging/linux/package.py "$out/linux" "$work/helpers/release" "$destdir"
helpers="$work/helpers/x86_64-pc-windows-gnu/release"
python3 -B packaging/windows/package.py "$out/windows" "$WINDOWS_MEDIA" "$zip" \
  --helpers "$helpers" --module-state "$helpers/vibeshine-module-state.exe"
```

The [Linux service](web-console.md#persistent-linux-service) uses the staged tree. Add `--pyrowave "$codec"` for the optional output of `packaging/linux/build-pyrowave`. For Windows, extract the ZIP into a short trusted directory and use that verified tree for [MSI authoring](../packaging/windows/setup/README.md). The Windows package preflight also checks the default Program Files image path budget.

## Publish the built-in feeds

After testing both packages, publish each platform from its full signed seed with GitHub CLI access to Nonary/Amaterasu-Modules. Run one publisher at a time for each platform.

```sh
python3 -I -B packaging/publish-host.py "$platform" "$out/$platform"
```

The publisher verifies the package and checks the existing release sequence. It uploads missing objects to the fixed `host-v1-linux-x64` or `host-v1-windows-x64` release, verifies their GitHub digests, then replaces `release.json`. Initial provisioning alone uses `--initialize` to prepare a draft. Keep older objects available to clients finishing downloads. GitHub assets use digest basenames. Custom mirrors retain the `objects/` directory layout.

## Keep a release available

Release envelopes are valid for 30 days for new installations and offers. Already accepted selections remain valid for startup. To keep a feed available without changing any module, use the latest valid package and a fresh sequence before the envelope expires.

```sh
python3 -B packaging/frozen.py "$platform" "$base" compose "$out" \
  --sequence "$sequence" --renew --key "release=$release_key"
```

Replace only the feed's `release.json` from `$out/offer` and keep the existing objects available. A host with the same modules sees no change or restart. Retain `$out/$platform` as the new base for installers and future updates. The command preserves all module versions, signatures and bytes.

If an envelope has already expired, use the [seed refresh procedure](../qualification/production-v1/README.md#signing) first. A same-sequence refresh is for creating a fresh seed. An existing host can reject a different envelope with a previously accepted sequence.

## What the checks cover

* `signed-installation` and `windows-shell` recalculate 28 launch inputs and 52 resolved dependencies and check both original inventories against pinned digests. They run the regression tests for changes and rollback evidence. These jobs check source and records. Only the local trials compare the programs on disk and run the signed offer.
* The [default branch ruleset](../.github/shell-ruleset.json) is disabled. Direct pushes to `main` do not require a pull request, a review or prior CI results. The [workflow](../.github/workflows/frozen-shell.yml) still reports both automated checks on pushes (including tags), pull requests and published releases. It can also be run manually or called by another workflow. It never publishes anything.
* The production check verifies the [pinned public root and executable hashes](../qualification/production-v1/pins.json). Run `python3 -B qualification/production-v1/verify.py "$PACKAGE_ROOT"` locally to compare both executable files to those pins. Production signing environments accept deployments from `main` only, without a separate reviewer.

## Local activation test

On Linux x64 with the project build helper, run `codex-project-build cargo build -p amaterasu-host-entry` and then `python3 -B tests/live_activation.py`. The test builds the frozen v1 verifier with temporary signing keys, starts a portable host with isolated state and a local feed, and uses its authenticated console API. It checks live console and policy replacement, invalid data, operator rollback, a pending pairing exchange that holds off native activation, and automatic recovery from a failed native trial. No installed service or production key is required.

## Optional local replay trials

Keep archived test packages on qualification machines. Never use production keys. The runner needs Python 3.12 or newer with cryptography 41 or newer. On Linux use Bubblewrap with user and network namespaces, binutils, FFmpeg, OpenSSL, Python cryptography in the system interpreter and the libraries required by the installed host. Run `cargo fetch --locked` in the reference workspace for the offline graph comparison. On Windows use an elevated x64 test account with an existing production-format machine vault, no desktop network consent and free loopback ports 48984, 48989 and 48990. The native trial uses a private profile and removes only the records it created.

On each platform prepare an independently pinned gzip tar archive with only `candidate.json`, the signed `candidate/release.json` and the differential payloads under `candidate/objects/<sha256>`. The trusted producer binds the payloads to the commit. Use the exact platform, changed IDs and full revision. Pairing changes require the expected capacity from 1 through 8.

```json
{"platform":"windows","revision":"0123456789abcdef0123456789abcdef01234567","changed":["host.pairing-policy"],"pairing_limit":3}
```

From `qualification/frozen-v1` run the following with the original package directory, the candidate archive, its independent digest, the release commit and a new proof directory.

```sh
python -B scripts/replay.py --package "$PACKAGE" --archive "$ARCHIVE" --pin "$PIN" --revision "$COMMIT" --proof "$PROOF"
```

The trial verifies the original deployment, stages the exact signed offer and checks live selection, client continuity, application listing, policy behavior when requested and rollback. It produces a local `receipt.json` only after success. Keep all detailed logs private.

Local replay is optional. Keep receipts for troubleshooting or comparing builds. Tags and releases do not require manual replay statuses or an approver list. Passing the automated checks alone does not prove that either installed application was replayed.
