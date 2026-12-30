"""Check maintainer attestations for the exact commit and two offer archives."""

import json
import os
import re
import subprocess

from check_reference import PINS


def verify(rows, revision, approvers):
    pins = {}
    for platform in PINS:
        context = "shell/replay-" + platform
        # The API returns the newest status first. Never accept a superseded pass.
        latest = next((s for s in rows if s["context"] == context), None)
        if not (
            latest
            and latest["state"] == "success"
            and latest["url"].endswith("/statuses/" + revision)
            and latest["creator"]["login"].lower() in approvers
            and re.fullmatch(r"sha256=[0-9a-f]{64}", latest["description"] or "")
        ):
            raise ValueError(f"Missing approved {context} for {revision}")
        pins[platform] = latest["description"][7:]
    return pins


def main():
    repo = os.environ["GITHUB_REPOSITORY"]
    revision = os.environ["GITHUB_SHA"]
    approvers = set(os.environ["APPROVERS"].lower().replace(",", " ").split())
    pages = json.loads(
        subprocess.check_output(
            [
                "gh",
                "api",
                f"repos/{repo}/commits/{revision}/statuses?per_page=100",
                "--paginate",
                "--slurp",
            ]
        )
    )
    pins = verify([s for page in pages for s in page], revision, approvers)
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
        for platform, digest in pins.items():
            print(f"{platform}_sha256={digest}", file=output)
            print(f"Verified {platform} attestation for {digest}")


if __name__ == "__main__":
    main()
