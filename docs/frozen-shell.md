# Frozen shell qualification

GitHub checks launcher inputs on Linux and native Windows. The [v1 reference workspace](../qualification/frozen-v1) contains the original shell source, launch inputs, locked dependency graph, test drivers and per-file hashes. It has no prebuilt executables, replay archives or signing keys. Changes to this workspace do not replace an installed executable.

## What the checks cover

* `signed-installation` and `windows-shell` recalculate 28 launch inputs and 52 resolved dependencies and check both original inventories against pinned digests. They run the regression tests for changes, approval and rollback evidence. These jobs check source and records. Only the local trials compare the programs on disk and run the signed offer.
* `shell/explicit-approval` runs the [default branch checker](../scripts/shell_review.py) on PR metadata. It covers the frozen workspace, live host entry, SDK pin, launch units, packaging launchers, dependency manifests and CI controls. The check examines both paths of a rename. An incomplete file listing cannot pass. Ordinary changes outside these paths pass automatically.
* The [default branch ruleset](../.github/shell-ruleset.json) requires a PR, an up-to-date branch and all three checks from GitHub Actions. No actor has a bypass.

## Explicit approval

A human listed in the repository variable `AMATERASU_SHELL_APPROVERS` posts a conversation comment on the PR. Use comma-separated logins. Only Nonary can approve their own PR, and only while listed. Replace the example SHA with the full current PR head.

```text
/approve-shell 0123456789abcdef0123456789abcdef01234567
Reason: Describe why a module cannot make this change.
Compatibility: State how existing signed selections and state remain usable.
Rollback: Identify the working package and recovery steps.
```

A new commit needs a new approval. Editing or deleting an approval triggers a fresh evaluation. Changing the approver list requires rechecking open PRs. Approval does not regenerate the baseline. Preserve the original hashes and support a separately reviewed reference if servicing ever becomes necessary.

## Local release trials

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

A listed maintainer reviews the local evidence and posts a commit status for each platform. Use `linux` or `windows` and the exact archive hash from the receipt. This is a human attestation. The CI service cannot independently observe the machine run.

```sh
gh api "repos/Nonary/Amaterasu/statuses/$COMMIT" -f state=success \
  -f context="shell/replay-$PLATFORM" -f description="sha256=$PIN"
```

Tags and published releases require both attestations. A publisher should call [the workflow](../.github/workflows/frozen-shell.yml) before publishing, require its success and compare each input with its returned `linux_sha256` or `windows_sha256`. A published event can only audit an existing release. The workflow never publishes anything.

## Migration plan for the current host

The existing `crates/vibeshine-host` launcher calls `streaming_host_runtime::Application::run` from the pinned `sdk/host-runtime`. That product currently links runtime behavior. A passing v1 reference check cannot establish that the production package uses the v1 loader.

1. Keep the current SDK and product as the compatibility baseline. Inventory the live startup, channels, admin and state paths, signed workers and each operating system's packaging. Pin the current installed bytes and compare those behaviors with the reference trials.
2. Expose the current runtime through the versioned signed entry contract on a separate package path. Move independently replaceable providers, settings and pairing policy behind that contract while keeping the existing SDK features. Verify grants, state continuity and fallback for mixed generations.
3. Test migration from a copy of each current installation, then test the real installer, rollback, desktop launch, machine vault, streaming and hardware restoration. Qualify macOS separately. The v1 evidence covers Linux x64 and Windows x64.
4. Change the default packaging only after those tests pass and the transition has explicit approval. Retain the original test baselines. Pin the production launcher and roots separately and prove that subsequent signed module releases work on that same installation.

The [production entry tests](../qualification/host-entry/README.md) exercise the current SDK, signed policy data, console and state compatibility in isolation. The compatibility launcher remains the default. These tests cannot satisfy the installed-shell release gate.
