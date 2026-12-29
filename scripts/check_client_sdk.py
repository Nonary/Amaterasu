"""Build the client plugins outside both source workspaces using the SDK archive."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
RUNTIME = ROOT / "sdk/host-runtime"
SDK = ROOT / "sdk/host"
EXAMPLES = {
    "client_extension": "VIBESHINE_TEST_CLIENT_WORKER",
    "client_menu": "VIBESHINE_TEST_CLIENT_MENU",
    "client_primary": "VIBESHINE_TEST_CLIENT_PRIMARY",
    "client_profiles": "VIBESHINE_TEST_CLIENT_PROFILES",
    "profiles_store": "VIBESHINE_TEST_PROFILES_STORE",
    "client_dialect": "VIBESHINE_TEST_CLIENT_DIALECT",
    "client_listener": "VIBESHINE_TEST_CLIENT_LISTENER",
    "client_text": "VIBESHINE_TEST_CLIENT_TEXT",
}


# Probe compiled artifacts, including generated console assets. Each marker
# must actually be present in the corresponding external worker. This is a
# regression check for accidental coupling, not a general dependency proof.
MARKERS = {
    "VIBESHINE_TEST_APOLLO_WORKER": (
        "Apollo Backwards Compatibility", "APOLLO_CLIENT_FPS", "Artemis app entry",
        "enable_legacy_ordering", "EAAC6159-089A-46A9-9E24-6436885F6610",
    ),
    "VIBESHINE_TEST_REMOTE_MENU": ("9a1c5a25-58fe-40e0-b9aa-7d3f0000000",),
    "VIBESHINE_TEST_CLIENT_DIALECT": ("WorkshopVersion", "/workshop/v1/", "/workshop/v1/streams", "inspect_play"),
    "VIBESHINE_TEST_CLIENT_MENU": ("SlateVersion", "31dabab3-4004-4488-82da-3ef164802d23"),
    "VIBESHINE_TEST_CLIENT_PRIMARY": ("orchardProof", "/orchard/actions"),
    "VIBESHINE_TEST_CLIENT_PROBE": (
        "SampleLive", "/example/titles", "/example/detail", "X-Clipboard-Error",
        "X-Bandwidth-Probe-Nonce", "x-ml-video.fecPercent", "PyroshineConditionalCancel",
    ),
}


def check_independent(path):
    data = path.read_bytes().lower()
    for group in MARKERS.values():
        for term in group:
            if term.lower().encode() in data:
                raise ValueError(f"{path} includes a provider-specific value: {term}")


def check_console(path):
    if not (path / "index.html").is_file() or not any(path.rglob("*.js")):
        raise ValueError(f"Missing compiled console at {path}")
    for asset in path.rglob("*"):
        if asset.is_file() and asset.suffix in {".html", ".js", ".css", ".json", ".mjs"}:
            check_independent(asset)
    print("Compiled console has no provider markers", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--allow-dirty", action="store_true", help="Package local SDK edits")
    parser.add_argument("--browser", action="store_true", help="Also run the built console fixture")
    parser.add_argument("--console-only", type=Path, help="Check just the built web assets")
    args = parser.parse_args()
    if args.console_only:
        check_console(args.console_only)
        return
    if args.browser:
        check_console(Path(os.environ.get("STREAMING_WEB_DIR", ROOT / "web/dist")))
    helper = shutil.which("codex-project-build")
    command = [helper, "cargo"] if helper else ["cargo"]

    def cargo(*flags, capture=False):
        return subprocess.run(
            [*command, *flags, "--offline", "--locked"], cwd=ROOT,
            check=True, stdout=subprocess.PIPE if capture else None,
            text=True,
        ).stdout

    metadata = json.loads(cargo("metadata", "--manifest-path", SDK / "Cargo.toml",
                                "--format-version=1", "--no-deps", capture=True))
    output = Path(metadata["target_directory"])
    package = tomllib.loads((SDK / "Cargo.toml").read_text())["package"]
    name = f'{package["name"]}-{package["version"]}'
    optional = ["--allow-dirty"] if args.allow_dirty else []
    cargo("package", "--manifest-path", SDK / "Cargo.toml", "-p", package["name"], *optional)
    archive = output / "package" / f"{name}.crate"
    print(f"{archive}  sha256={hashlib.sha256(archive.read_bytes()).hexdigest()}", flush=True)

    with tempfile.TemporaryDirectory(prefix="client-sdk-") as folder:
        directory = Path(folder)
        if directory.is_relative_to(ROOT):
            raise ValueError("Set TMPDIR outside the source checkout")
        with tarfile.open(archive) as tar:
            tar.extractall(directory, filter="data")
        # Cargo normalizes archive mtimes. Refresh only the temporary copy.
        # A reused target directory must not consider an old build of the
        # same version fresh after the contents of the archive have changed.
        for source in (directory / name).rglob("*"):
            if source.is_file():
                source.touch()
        # Inherit only the SDK and lint declarations the real plugin needs.
        # Relative source paths into Core or the parent tree cannot resolve.
        shutil.copytree(ROOT / "sdk/modules/host/apollo-compat", directory / "apollo",
                        copy_function=shutil.copyfile)
        shutil.copytree(ROOT / "sdk/modules/host/remote-sessions", directory / "menu",
                        copy_function=shutil.copyfile)
        # This fixture is deliberately absent from the SDK archive. It is
        # built as an ordinary third-party binary with just one dependency.
        probe = directory / "probe"
        (probe / "src").mkdir(parents=True)
        shutil.copyfile(RUNTIME / "crates/core/tests/fixtures/client-probe.rs",
                        probe / "src/main.rs")
        (probe / "Cargo.toml").write_text(
            '[package]\nname = "client-probe"\nversion = "0.1.0"\nedition = "2024"\n'
            '[dependencies]\nstreaming-host-sdk = {workspace = true, features = ["worker"]}\n'
            '[lints]\nworkspace = true\n'
        )
        manifest = directory / "Cargo.toml"
        manifest.write_text(
            '[workspace]\nmembers = ["apollo", "menu", "probe"]\nresolver = "3"\n'
            f'exclude = ["{name}"]\n[workspace.dependencies]\n'
            f'streaming-host-sdk = {{path = "{name}", version = "={package["version"]}"}}\n'
            '[workspace.lints.rust]\nunsafe_code = "deny"\n'
        )
        subprocess.run([*command, "generate-lockfile", "--offline", "--manifest-path", manifest],
                       cwd=ROOT, check=True)
        cargo("test", "--manifest-path", manifest, "--workspace")
        env = dict(os.environ, STREAMING_TEST_APP_ROOT=str(ROOT))

        def build(targets, *flags):
            result = cargo(*flags, "--message-format=json-render-diagnostics", capture=True)
            artifacts = {}
            for line in result.splitlines():
                item = json.loads(line)
                if item["reason"] == "compiler-artifact" and item["executable"]:
                    artifacts[item["target"]["name"]] = item["executable"]
            for target, variable in targets.items():
                env[variable] = artifacts[target]

        build({"streaming-host-apollo-worker": "VIBESHINE_TEST_APOLLO_WORKER"},
              "build", "--manifest-path", directory / "apollo/Cargo.toml", "--features", "worker",
              "--bin", "streaming-host-apollo-worker")
        build({"streaming-host-session-menu-worker": "VIBESHINE_TEST_REMOTE_MENU"},
              "build", "--manifest-path", directory / "menu/Cargo.toml", "--features", "worker",
              "--bin", "streaming-host-session-menu-worker")
        build({"client-probe": "VIBESHINE_TEST_CLIENT_PROBE"},
              "build", "--manifest-path", probe / "Cargo.toml")
        build(EXAMPLES, "build", "--manifest-path", directory / name / "Cargo.toml",
              "--features", "worker", *(flag for example in EXAMPLES for flag in ("--example", example)))
        # Check the normal executable as well as the test harness that
        # substitutes disposable protected storage for live listener tests.
        # Keep this build separate from the developer's normal debug binary.
        build({"vibeshine-core": "VIBESHINE_TEST_UNBUNDLED_BIN"}, "build",
              "--target-dir", output / "independent",
              "-p", "vibeshine-host", "--no-default-features", "--bin", "vibeshine-core")
        build({"streaming_host_runtime": "VIBESHINE_TEST_MINIMAL_HOST"}, "test", "--no-run",
              "--manifest-path", RUNTIME / "Cargo.toml", "-p", "streaming-host-runtime",
              "--no-default-features", "--lib")

        for variable, terms in MARKERS.items():
            worker = Path(env[variable]).read_bytes()
            for term in terms:
                if term.encode() not in worker:
                    raise ValueError(f"Stale marker for {variable}: {term}")
        check_independent(Path(env["VIBESHINE_TEST_UNBUNDLED_BIN"]))
        check_independent(Path(env["VIBESHINE_TEST_MINIMAL_HOST"]))
        print("Verified worker markers and their absence from the unbundled host", flush=True)

        def verify(*filters, ignored=False):
            # Cargo flags precede the libtest arguments.
            subprocess.run(
                [*command, "test", "--offline", "--locked", "--manifest-path", RUNTIME / "Cargo.toml",
                 "-p", "streaming-host-core", "--lib",
                 "--", *filters, *(["--ignored"] if ignored else []), "--test-threads=1"],
                cwd=ROOT, env=env, check=True,
            )

        verify("client_protocol::signed", ignored=True)
        verify("client_protocol::primary::replacement", "client_protocol::menu")
        verify("apollo", "media::tests::dialect", "video_preferences_only_narrow_valid_negotiation", "initial_repair_",
               "client_protocol::probe", "client_protocol::dialect::live_streams")
        if args.browser:
            verify("tests::apollo::console_in_browser", "primary::replacement_console_in_browser", ignored=True)


if __name__ == "__main__":
    main()
