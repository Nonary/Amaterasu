"""Publish only the signed selection and its objects to a fixed public host tag."""
import argparse
import json
from pathlib import Path
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from frozen import SEED, release, require, verified_files

REPO = "Nonary/Amaterasu-Modules"


def gh(*args):
    return subprocess.check_output(["gh", *args], text=True)


def publish(platform, package, initialize=False):
    verified_files(package, platform)
    seed = package / SEED
    selection = seed / "release.json"
    document, _ = release.read_release(selection)
    tag = f"host-v1-{platform}-x64"
    repo = ["-R", REPO]
    if initialize:
        gh("release", "create", tag, *repo, "--draft", "--latest=false", "--title",
           f"Amaterasu signed host modules · {platform.title()} x64",
           "--notes", "Machine-readable signed feed for the frozen v1 launcher. "
           "Use Core module updates in Amaterasu to install these objects.")

    def inventory():
        view = json.loads(gh("release", "view", tag, *repo, "--json", "assets,isDraft"))
        return view["isDraft"], {a["name"]: a for a in view["assets"]}

    def matches(asset, path):
        return asset.get("digest") == "sha256:" + release.digest(path)

    draft, assets = inventory()
    current = assets.get(selection.name)
    if current and not matches(current, selection):
        raw = gh("api", f"repos/{REPO}/releases/assets/{current['apiUrl'].split('/')[-1]}",
                 "-H", "Accept: application/octet-stream")
        trust = list(release.trust_chain(seed))[-1]
        previous = release.verify(trust["releases"], "release", json.loads(raw))
        require(previous["platform"] == document["platform"] and
                previous["project"] == document["project"] and
                previous["sequence"] < document["sequence"], "refusing a stale or conflicting release")
    require(draft or current, "public feed missing its previous selection")
    objects = sorted({seed / "objects" / json.loads(m["signed"])["sha256"]
                      for m in document["modules"]})
    missing = [p for p in objects if p.name not in assets]
    if missing:
        gh("release", "upload", tag, *repo, *missing)
        _, assets = inventory()
    require(all(matches(assets[p.name], p) for p in objects), "object upload mismatch")
    if not current or not matches(current, selection):
        observed = inventory()[1].get(selection.name)
        require((observed or {}).get("id") == (current or {}).get("id"), "feed changed during upload")
        gh("release", "upload", tag, *repo, selection, "--clobber")
    require(matches(inventory()[1][selection.name], selection), "metadata upload mismatch")
    if draft:
        gh("release", "edit", tag, *repo, "--draft=false", "--latest=false")
        # GitHub can still pick a newly published tag as Latest. Keep legacy
        # clients on the Stable catalog without promoting another host tag.
        def latest():
            return gh("api", f"repos/{REPO}/releases/latest", "--jq", ".tag_name").strip()

        if latest() == tag:
            gh("release", "edit", "modules-stable", *repo, "--latest")
            require(latest() == "modules-stable", "check the repository's Latest release")
    print(f"https://github.com/{REPO}/releases/tag/{tag}", document["sequence"], len(objects))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("platform", choices=["linux", "windows"])
    parser.add_argument("package", type=Path)
    parser.add_argument("--initialize", action="store_true", help="create a new draft for the first publication")
    args = parser.parse_args()
    publish(args.platform, args.package, args.initialize)
