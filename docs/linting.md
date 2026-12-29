# Lifecycle lint checks

Run both the host and the standalone SDK checks from the host checkout:

```sh
python3 scripts/check_lints.py
```

The script uses `codex-project-build` when available, including its verified
ArchivedGames build directory. Elsewhere it uses Cargo's normal target directory.
`CARGO_TARGET_DIR` can select a separate directory. The script checks Amaterasu,
the SDK host runtime, the SDK interfaces and the SDK plugin manager in their
own workspaces with all features and targets.
CI also runs `python3 scripts/check_lints.py --dylint-only --self-test` to prove
that prohibited examples fail for the expected lint and compliant examples pass.
Rust unit-test scopes allow intentional failure assertions. Production code is
still checked in the ordinary library build.
The gate compiles the current operating system's code. `--all-targets` includes
Cargo binaries, examples and tests; it does not compile inactive Windows or macOS
`cfg` branches. The configured CI gate runs on Linux.

## Setup

Keep the normal compiler for ordinary development. Dylint uses a separate pinned
nightly, selected by `tools/invariant-lints/rust-toolchain.toml`:

```sh
rustup toolchain install nightly-2026-08-20 --profile minimal --component rustc-dev --component llvm-tools-preview
cargo install --locked --version 6.4.0 cargo-dylint dylint-link
```

The lint library also pins `dylint_linting`, the compatible `clippy_utils` commit,
and its dependency lockfile. Upgrade these and the nightly together, then run the
self-tests and both source workspaces. No nightly override is set for the host.
On a distro-Rust host, rustup can coexist with the system compiler; register it
with `rustup toolchain link system /usr` and `rustup default system` if appropriate
for that host. The check script also looks in Cargo's `bin` directory for tools.

To run just one stage:

```sh
python3 scripts/check_lints.py --clippy-only
python3 scripts/check_lints.py --dylint-only --self-test
```

## Critical failure reminders

`vibeshine_critical_failure` warns when code uses a registered critical
`ReasonCode` or explicitly selects `Classification::Critical`. The warning says
that critical failure must be reserved for a verified requirement that prevents
continuing the affected stream or delivery, after considering safe fallbacks.
It follows aliases and the actual reason registry, including new critical reason
declarations. It does not mistake a local plugin error or a warning for authority
to terminate a stream.

These are review reminders, not blanket prohibitions: valid critical failures
remain allowed. The runner deliberately keeps this lint at warning level while
ordinary Clippy checks remain strict. A lint cannot decide whether runtime
evidence really justifies the critical classification. A local provider error can
also end preparation indirectly. If every attempt stops before a safe fallback,
the host can run out of time and send an unavailable response without making a
critical denial.

`vibeshine_unresolved_critical_propagation` makes that handoff a build error
when `Result::inspect_err` observes both a registered critical reason and
`FallbackStatus::Untested`, then `?` immediately exits the caller. An
observation leaves the error unchanged. Handle it explicitly, try compatible
fallbacks, and use the existing audited deferral when evidence is still pending.
The fixture checks the original propagation pattern and an explicit deferral.
Runtime tests still need to prove that a compatible fallback is attempted and
that its output reaches the caller.

## Missing feature warnings

`vibeshine_feature_without_warning` checks paths through `if` and `match` code
that disable a recognizable feature. The first supported forms are:

- Assigning `false` to `enabled`, `*_enabled`, or `enable_*` fields/variables.
- Assigning `true` to `disabled` or `*_disabled` fields/variables.
- Calling `disable()`, `disable_feature()`, or `set_enabled(false)`.
- Writing `TuningValue::Bool(false)` or text `"disabled"` / `"off"` into encoder
  tuning maps.

For example, this produces a diagnostic on the assignment:

```rust,ignore
if !hdr_available {
    self.hdr_enabled = false;
}
```

This passes:

```rust,ignore
if !hdr_available {
    let _ = logger.log_warning(
        "HDR unavailable", "The backend cannot provide HDR", "Streaming continues in SDR",
    );
    self.hdr_enabled = false;
}
```

The check follows branches and early returns. Logging only in another branch,
logging on only some paths, or putting a log call in an uncalled closure does not
satisfy it. It recognizes the SDK Logger warning methods and EncoderError's
`warn` / `warn_action` wrappers, including fully qualified calls. Logging may
precede or follow the change if the disabling path reaches it before returning.
Missing feature warnings fail the runner and CI.

The feature forms are a detection inventory, not a claim that an arbitrary
Boolean or assignment always represents a feature. Unusual representations
(such as removing an optional provider) need another selector. Arbitrary helper
calls, dynamic dispatch, condition correlations, and feature meaning cannot be
inferred reliably by this first check. It is conservative around loop control.
It checks that a warning call occurs, not that its prose is accurate, its sink
succeeds, or its contents are safe. Keep the lifecycle scenario tests.

## Reviewed exceptions

When the code writes an already-disabled value, there may be no transition to
log. Prefer checking the old state and logging the actual transition. If that
relationship is beyond the analyzer, explain it at the specific statement:

```rust,ignore
#[cfg_attr(
    dylint_lib = "vibeshine_invariants",
    expect(
        vibeshine_feature_without_warning,
        reason = "The preceding branch logs when the feature was enabled; this also writes an already-disabled value.",
    )
)]
config.tuning.insert("feature".into(), TuningValue::Bool(false));
```

Add the `dylint_lib` value to the crate's `unexpected_cfgs` configuration when
using this attribute. An obsolete `expect` fails the check. Do not suppress a
whole production module merely to silence a newly detected missing warning.
