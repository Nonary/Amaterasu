#!/usr/bin/env python3
"""Run the host and standalone SDK lints, optionally testing the lint rules."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
LIBRARY = ROOT / "tools/invariant-lints"
FIXTURES = LIBRARY / "ui/Cargo.toml"
VERSION = "6.4.0"
MANIFESTS = (
    ROOT / "Cargo.toml",
    ROOT / "sdk/host/Cargo.toml",
    ROOT / "sdk/host-plugins/Cargo.toml",
    ROOT / "sdk/host-runtime/Cargo.toml",
)


def run(command, env, *, cwd=ROOT, capture=False):
    print("+ " + " ".join(map(str, command)), flush=True)
    return subprocess.run(
        list(map(str, command)), cwd=cwd, env=env, text=True,
        stdout=subprocess.PIPE if capture else None,
        stderr=subprocess.PIPE if capture else None,
        check=False,
    )


def checked(command, env, **kwargs):
    result = run(command, env, **kwargs)
    if result.returncode:
        if kwargs.get("capture"):
            print(result.stdout, result.stderr, file=sys.stderr)
        raise SystemExit(result.returncode)
    return result


def cargo_messages(output):
    for line in output.splitlines():
        try:
            yield json.loads(line)
        except json.JSONDecodeError:
            continue


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--clippy-only", action="store_true")
    group.add_argument("--dylint-only", action="store_true")
    parser.add_argument("--self-test", action="store_true", help="also check passing and failing lint fixtures")
    args = parser.parse_args()
    if args.clippy_only and args.self_test:
        parser.error("--self-test requires Dylint")

    env = os.environ.copy()
    # Also support hosts with distro Rust and rustup installed alongside it.
    cargo_bin = Path(env.get("CARGO_HOME", Path.home() / ".cargo")) / "bin"
    env["PATH"] = str(cargo_bin) + os.pathsep + env.get("PATH", "")
    helper = shutil.which("codex-project-build", path=env["PATH"])
    cargo = [helper, "cargo"] if helper else ["cargo"]
    if helper and not env.get("CARGO_TARGET_DIR"):
        result = checked([helper, "cargo-dir"], env, capture=True)
        env["CARGO_TARGET_DIR"] = result.stdout.strip()
    # Nested Cargo invocations in Dylint use this same per-checkout target.
    env.setdefault("CARGO_INCREMENTAL", "0")
    env.setdefault("CARGO_BUILD_JOBS", "10")
    env.setdefault("CARGO_PROFILE_DEV_DEBUG", "line-tables-only")

    if not args.dylint_only:
        for manifest in MANIFESTS:
            checked(cargo + ["clippy", "--manifest-path", manifest, "--workspace",
                             "--all-targets", "--all-features", "--locked", "--", "-D", "warnings"], env)

    if args.clippy_only:
        return
    if not shutil.which("rustup", path=env["PATH"]):
        raise SystemExit("Dylint requires rustup; see docs/linting.md for the pinned setup.")
    version = run(["cargo", "dylint", "--version"], env, capture=True)
    if version.returncode or version.stdout.strip() != f"cargo-dylint {VERSION}":
        raise SystemExit(f"Install cargo-dylint and dylint-link {VERSION}; see docs/linting.md.")

    lint_env = env.copy()
    lint_env["DYLINT_RUSTFLAGS"] = env.get("DYLINT_RUSTFLAGS", "") + " -D vibeshine_feature_without_warning -D vibeshine_unresolved_critical_propagation -D unfulfilled_lint_expectations -W vibeshine_critical_failure"
    dylint = cargo + ["dylint", "--path", LIBRARY, "--fail-on-no-libraries"]
    for manifest in MANIFESTS:
        checked(dylint + ["--manifest-path", manifest, "--", "--workspace",
                          "--all-targets", "--all-features", "--locked"], lint_env)

    if args.self_test:
        test_env = lint_env.copy()
        fixtures = dylint + ["--manifest-path", FIXTURES, "--", "--locked", "--message-format=json"]
        checked(fixtures + ["--example", "pass"], test_env, capture=True)
        test_check = checked(fixtures + ["--example", "pass", "--tests"], test_env, capture=True)
        if not any(message.get("reason") == "compiler-artifact"
                   and message.get("target", {}).get("name") == "pass"
                   and message.get("profile", {}).get("test")
                   for message in cargo_messages(test_check.stdout)):
            raise SystemExit("The passing fixture was not checked in test mode.")
        print("PASS compliant code and test assertions", flush=True)
        for example, code, count, status in (
            ("critical_failure", "vibeshine_critical_failure", 3, 0),
            ("missing_feature_warning", "vibeshine_feature_without_warning", 6, 1),
            ("disable_call", "vibeshine_feature_without_warning", 2, 1),
            ("unresolved_critical", "vibeshine_unresolved_critical_propagation", 1, 1),
        ):
            example_env = test_env
            if example == "unresolved_critical":
                example_env = dict(test_env, DYLINT_RUSTFLAGS=test_env["DYLINT_RUSTFLAGS"] + " -A vibeshine_critical_failure")
            result = run(fixtures + ["--example", example], example_env, capture=True)
            codes = []
            for message in cargo_messages(result.stdout):
                if message.get("reason") == "compiler-message":
                    diagnostic = message["message"]
                    if diagnostic.get("code"):
                        codes.append(diagnostic["code"]["code"])
            if bool(result.returncode) != bool(status) or codes.count(code) != count or any(c != code for c in codes):
                print(result.stdout, result.stderr, file=sys.stderr)
                raise SystemExit(f"{example}: expected exactly {count} {code} diagnostics; got {codes}")
            print(f"PASS {example}: {count} expected {code} diagnostics", flush=True)



if __name__ == "__main__":
    main()
