"""Post a required head status using only trusted GitHub metadata."""

import json
import os
import re
import subprocess

CONTEXT = "shell/explicit-approval"
PROTECTED = (
    "qualification/frozen-v1/",
    "qualification/production-v1/",
    "crates/vibeshine-host/",
    ".github/workflows/",
    ".github/actions/",
    ".cargo/",
    "crates/amaterasu-shell/",
    "packaging/linux/shared-pool/",
    "packaging/modules/tests/",
)
FILES = {
    ".github/shell-ruleset.json",
    "tests/test_shell_ci.py",
    ".gitattributes",
    "sdk",
    "streaming-sdk",
    "Cargo.lock",
    "build.rs",
    ".gitmodules",
    "Cargo.toml",
    "packaging/modules/shell-v1.json",
    "packaging/linux/modular.conf",
    "packaging/windows/Amaterasu.cmd",
    "packaging/windows/setup/HostLauncher.cs",
    "packaging/windows/setup/build.ps1",
    "packaging/windows/package.py",
    "packaging/windows/setup/launcher.manifest",
    "scripts/check_shell.py",
    "scripts/shell_review.py",
    "scripts/release_candidate.py",
}


def protected(path):
    return (
        path in FILES
        or path.startswith(PROTECTED)
        or path.startswith("packaging/linux/")
        and path.endswith((".service", ".socket"))
    )


def requires_review(files, count):
    if len(files) != count:
        raise ValueError("Incomplete pull request file list")
    return any(
        protected(item["filename"]) or protected(item.get("previous_filename", ""))
        for item in files
    )


def approval(comments, head, author, approvers):
    for item in comments:
        user = item["user"]
        login = user["login"].lower()
        if (
            user["type"] != "User"
            or login not in approvers
            or (login == author.lower() and login != "nonary")
        ):
            continue
        lines = (item["body"] or "").strip().splitlines()
        if lines[:1] != [f"/approve-shell {head}"]:
            continue
        if all(
            any(line.startswith(key) and line[len(key) :].strip() for line in lines[1:])
            for key in ("Reason:", "Compatibility:", "Rollback:")
        ):
            return item
    return None


def api(path, *, pages=False, **fields):
    cmd = ["gh", "api", f"repos/{os.environ['GITHUB_REPOSITORY']}/{path}"]
    if pages:
        cmd += ["--paginate", "--slurp"]
    for key, value in fields.items():
        cmd += ["-f", f"{key}={value}"]
    data = json.loads(subprocess.check_output(cmd))
    if pages:
        return [row for page in data for row in page]
    return data


def main():
    number = int(os.environ["PR_NUMBER"])
    pr = api(f"pulls/{number}")
    if pr["state"] != "open" or pr["base"]["ref"] != os.environ["DEFAULT_BRANCH"]:
        return
    head = pr["head"]["sha"]
    if not re.fullmatch("[0-9a-f]{40}", head):
        raise ValueError("Invalid head SHA")

    def status(state, message):
        api(
            f"statuses/{head}",
            state=state,
            context=CONTEXT,
            description=message,
            target_url=f"{os.environ['GITHUB_SERVER_URL']}/{os.environ['GITHUB_REPOSITORY']}/actions/runs/{os.environ['GITHUB_RUN_ID']}",
        )
        print(message)

    status("pending", "Checking the PR against the protected shell paths")
    files = api(f"pulls/{number}/files?per_page=100", pages=True)
    if not requires_review(files, pr["changed_files"]):
        status("success", "No shell or gate changes")
        return
    approvers = set(os.environ["APPROVERS"].lower().replace(",", " ").split())
    review = approval(
        api(f"issues/{number}/comments?per_page=100", pages=True),
        head,
        pr["user"]["login"],
        approvers,
    )
    if not review:
        status(
            "failure",
            "Explicit shell approval required. See docs/frozen-shell.md",
        )
        raise SystemExit(
            f"Missing /approve-shell {head} with Reason, Compatibility and Rollback"
        )
    status(
        "success",
        f"Approved by {review['user']['login']} in PR #{number}, comment {review['id']}",
    )


if __name__ == "__main__":
    main()
