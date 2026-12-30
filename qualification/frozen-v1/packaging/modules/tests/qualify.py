"""Freeze an OS installation once, then exercise signed offers without a compiler or signing keys."""

import argparse
import concurrent.futures
import json
import os
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path[:0] = [str(HERE.parent), str(ROOT / "scripts")]
import check_shell
import installation
import release

SCENARIOS = (
    "media",
    "composition",
    "browser",
    "updater",
    "policy",
    "account",
    "interfaces",
    "recovery",
    "assets",
    "provider",
    "fresh",
    "desktop",
    "operator",
    "attached",
    "vkms",
)


def inventory(directory):
    records = {}
    for path in sorted(directory.rglob("*")):
        if path.is_symlink() or not (path.is_dir() or path.is_file()):
            raise ValueError(f"unexpected link or special file: {path}")
        if path.is_file():
            records[path.relative_to(directory).as_posix()] = release.digest(path)
    return records


def compare(original, actual):
    if original != actual:
        diff = sorted(
            k for k in set(original) | set(actual) if original.get(k) != actual.get(k)
        )
        raise ValueError("the installation changed: " + ", ".join(diff))


def freeze(package, reference):
    check_shell.check(
        json.loads(check_shell.REFERENCE.read_bytes()),
        {
            "inputs": check_shell.launcher_sources(),
            "dependencies": check_shell.dependencies(),
        },
    )
    windows = (package / "vibeshine-core.exe").is_file()
    files = installation.signed_files(package, windows=windows)
    records = inventory(package)
    if not records.keys() == files.keys():
        raise ValueError("unexpected package contents")
    # Use a dedicated runner's prior artifact. Preserve its digest separately.
    release.save(
        reference,
        {
            "format": 1,
            "platform": "windows" if windows else "linux",
            "deployment": records,
            "launch": json.loads(check_shell.REFERENCE.read_bytes()),
        },
    )
    print(release.digest(reference))


def verify(package, reference, pin, *, platform="linux"):
    if not pin or release.digest(reference) != pin:
        raise ValueError("wrong reference digest")
    data = json.loads(reference.read_bytes())
    if data["format"] != 1 or data["platform"] != platform:
        raise ValueError(f"the {platform} gate needs a {platform} archive")
    compare(data["deployment"], inventory(package))
    check_shell.check(
        data["launch"],
        {
            "inputs": check_shell.launcher_sources(),
            "dependencies": check_shell.dependencies(),
        },
    )
    installation.signed_files(package, windows=platform == "windows")
    return data["deployment"]


def evidence(log, variant, scenario, installed):
    reports = [
        json.loads(line)
        for line in log.read_text().splitlines()
        if line.startswith("{")
    ]

    def records(kind):
        return [x for x in reports if x["kind"] == kind]

    (final,) = records("success")
    if (
        reports[-1] != final
        or final["variant"] != variant
        or final["scenario"] != scenario
        or final["immutable"] != len(installed)
        or final["shell"] != installed["vibeshine-core"]
    ):
        raise ValueError("inconsistent outcome in " + str(log))
    (frozen,) = records("frozen")
    compare(installed, frozen["files"])
    if scenario == "candidate":
        (stage,) = records("stage")
        trials = records("release-trial")
        labels = ["baseline", "candidate", "rollback"]
        if (
            not stage["changed"]
            or stage["pending"] == frozen["graph"]
            or [item["label"] for item in trials] != labels
            or len({item["offer"] for item in trials}) != 1
            or [item["graph"] for item in trials]
            != [frozen["graph"], stage["pending"], frozen["graph"]]
            or len(records("rollback")) != 1
            or [r["label"] for r in records("titles")] != labels
            or len(records("started")) != 3
            or len({tuple(r["identity"]) for r in records("started")}) != 1
            or (
                "host.pairing-policy" in stage["changed"]
                and [r["label"] for r in records("pair_closed")] != labels
            )
        ):
            raise ValueError("missing release activation or rollback evidence")
        return {
            **final,
            "log": release.digest(log),
            "stages": 1,
            "offer": trials[1]["offer"],
            "changed": stage["changed"],
        }
    if scenario == "media":
        stages = records("stage")
        changes = [r["changed"] for r in stages]
        if len(records("system-images")) != 12:
            raise ValueError("missing system library inventory")
        if changes != [
            [name]
            for name in (
                "host.encode",
                "host.input",
                "host.remote-sessions",
                "host.release-client",
            )
        ]:
            raise ValueError("a single-provider release changed extra files")
        if any(len(r["objects"]) != 1 for r in stages) or len(records("rollback")) != 4:
            raise ValueError("missing independent delivery or reversal")
        pictures = [
            s for s in records("stream") if s["label"].startswith("host.encode-")
        ]
        if [s["midstream_decode"] > 0 for s in pictures] != [False, True, False]:
            raise ValueError(
                "receiver could not demonstrate independent recovery frames"
            )
        if [r["revision"] for r in records("updater")] != [1, 2, 1]:
            raise ValueError("updater did not change and recover")
    if scenario == "startup":
        (stage,) = records("stage")
        if (
            stage["changed"] != ["host.entry"]
            or len(stage["objects"]) != 1
            or len(records("rollback")) != 1
            or len(records("announcement")) != 3
            or not records("announcement")[1]["message"]
        ):
            raise ValueError(
                "missing independent startup update or actual announcement"
            )
    if scenario == "composition":
        steps = records("stage")
        results = records("composition")
        if (
            [s["changed"] for s in steps]
            != [["host.entry"], ["host.sessions"], ["host.enrollment"]]
            or any(len(s["objects"]) != 1 for s in steps)
            or len(records("rollback")) != 3
            or len(records("system-images")) != 9
            or [s["policy_report"] for s in results] != [i == 1 for i in range(9)]
            or [s["session_version"] for s in results]
            != ["1" if i == 4 else None for i in range(9)]
            or [s["limit"] for s in results] != [1 if i == 7 else 2 for i in range(9)]
        ):
            raise ValueError(
                "the CLI, session route and pairing code did not change independently"
            )
    if scenario in {"policy", "adoption", "browser", "account"}:
        enrolled = records("enrolled")
        expected = ["upgrade", "rollback"]
        if scenario == "account":
            expected.append("proton-activation")
        if (
            [r["label"] for r in enrolled] != expected
            or len({r["uuid"] for r in enrolled}) != 1
            or any(r["client"] != 3 or r["pair_status"] != 1 for r in enrolled)
            or any(r["host"] != records("started")[0]["identity"][1] for r in enrolled)
            or enrolled[0]["uuid"] == records("started")[0]["identity"][2]
        ):
            raise ValueError("third client did not remain paired through rollback")
        if len(records("system-images")) != 3:
            raise ValueError("missing system library hashes")
        (stage,) = [r for r in records("stage") if r["name"] == "three"]
        if len(records("stage")) != (2 if scenario == "account" else 1):
            raise ValueError("unexpected release in policy trial")
        (policy,) = records("policy")
        if (
            stage["changed"] != ["host.pairing-policy"]
            or len(stage["objects"]) != 1
            or policy["limits"] != [2, 3, 1, 2]
        ):
            raise ValueError("missing policy-only change or live verification")
        if len({tuple(r["identity"]) for r in records("started")}) != 1:
            raise ValueError("identity continuity was not observed")
    return {**final, "log": release.digest(log), "stages": len(records("stage"))}


def one(args, installed, manifest, variant, scenario):
    tag = f"{variant}-{scenario}"
    proof = args.proof / tag
    env = dict(os.environ, PROOF=str(proof.resolve()))
    for name in ("CLIENT", "CHROMIUM", "BROWSER_MODULES"):
        env.pop(name, None)
    if scenario == "media":
        if not args.client:
            raise ValueError(
                "a compiled Moonlight receiver and input probe are required"
            )
        env["CLIENT"] = str(args.client.resolve())
    if scenario in {"browser", "assets", "updater"}:
        if not args.chromium or not args.browser_modules:
            raise ValueError("provide Chromium and a Playwright node_modules directory")
        env.update(
            CHROMIUM=str(args.chromium.resolve()),
            BROWSER_MODULES=str(args.browser_modules.resolve()),
        )
    log = args.proof / (tag + ".log")
    try:
        with log.open("xb") as output:
            subprocess.run(
                [
                    "bash",
                    HERE / "isolated.sh",
                    args.package.resolve(),
                    args.feeds.resolve(),
                    manifest.resolve(),
                    variant,
                    scenario,
                ],
                env=env,
                stdout=output,
                stderr=subprocess.STDOUT,
                check=True,
                timeout=420,
            )
        outcome = evidence(log, variant, scenario, installed)
        if scenario == "candidate":
            plan = json.loads((args.feeds / "candidate.json").read_bytes())
            if outcome["offer"] != release.digest(
                args.feeds / "candidate/release.json"
            ) or (outcome["changed"] != sorted(plan["changed"])):
                raise ValueError("trial did not exercise the supplied release offer")
    except Exception:
        print(f"FAILED {tag}, see {log}", file=sys.stderr, flush=True)
        raise
    print(f"PASS {tag}", flush=True)
    return outcome


def run(args, variants=("standard", "modular")):
    installed = verify(args.package, args.reference, args.pin)
    args.proof.mkdir(parents=True)
    manifest = args.proof / "installed.sha256"
    manifest.write_text(
        "".join(f"{sha}  ./{name}\n" for name, sha in installed.items())
    )
    selected = args.scenario or SCENARIOS
    cases = [(v, s) for s in selected for v in variants]
    if len(set(cases)) != len(cases):
        raise ValueError("duplicate scenario")
    with concurrent.futures.ThreadPoolExecutor(max_workers=args.jobs) as pool:
        futures = [pool.submit(one, args, installed, manifest, *case) for case in cases]
        outcomes = [job.result() for job in futures]
    compare(installed, verify(args.package, args.reference, args.pin))
    result = {
        "reference": args.pin,
        "files": len(installed),
        "complete": set(selected) == set(SCENARIOS),
        "trials": outcomes,
    }
    release.save(args.proof / "result.json", result)
    print(
        f"Verified {len(outcomes)} trials and {len(installed)} immutable installed files"
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="action", required=True)
    save = commands.add_parser(
        "freeze", help="provisioning only, never run on a release candidate"
    )
    test = commands.add_parser(
        "run", help="validate an older, independently pinned archive"
    )
    for command in (save, test):
        command.add_argument("--package", type=Path, required=True)
        command.add_argument("--reference", type=Path, required=True)
    test.add_argument(
        "--pin", required=True, help="trusted SHA-256 of the archived reference"
    )
    for name in ("proof", "feeds", "client", "chromium", "browser-modules"):
        test.add_argument("--" + name, type=Path, required=name in ("proof", "feeds"))
    test.add_argument("--jobs", type=int, default=1, choices=range(1, 5))
    test.add_argument(
        "--scenario",
        choices=(*SCENARIOS, "startup", "candidate"),
        action="append",
        help="development subset, defaults to all",
    )
    args = parser.parse_args()
    if args.action == "freeze":
        freeze(args.package, args.reference)
    else:
        run(args)


if __name__ == "__main__":
    main()
