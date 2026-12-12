"""Check published GitHub Release inputs for Homebrew and npm distribution."""

import argparse
import json
import os
from pathlib import Path
import subprocess

import desktop_updater
import validate_release_assets as assets
from render_homebrew import DEFAULT_REPO as REPO

ROOT = Path("release-assets")


def check_release(tag, *, allow_prerelease=False):
    version = tag.removeprefix("v")
    if tag != f"v{version}" or not assets.SEMVER_RE.fullmatch(version):
        raise ValueError("expected a canonical vX.Y.Z release tag")
    prerelease = "-" in version
    if prerelease and not allow_prerelease:
        raise ValueError("only stable releases are allowed")
    endpoint = f"tags/{tag}" if prerelease else "latest"
    release = json.loads(subprocess.check_output(["gh", "api", f"repos/{REPO}/releases/{endpoint}"]))
    if (release["tag_name"] != tag or release["draft"] is not False
            or release["prerelease"] is not prerelease or not release["published_at"]):
        raise ValueError("expected the latest published stable release or the requested prerelease")
    # The opt-in for future builds says nothing about a previously published tag.
    # The feed selects a complete contract. Even one stray updater file fails.
    published = [asset["name"] for asset in release["assets"]]
    names = assets.canonical_assets(version, include_desktop=True)
    if desktop_updater.FEED in published:
        names.extend(desktop_updater.extra_assets(version))
    names.append(assets.MANIFEST_NAME)
    if sorted(published) != sorted(names):
        raise ValueError("published asset names differ from the canonical release")
    # Pin both the set and each name-to-ID binding across environment approval.
    # A sorted list of IDs alone cannot detect two assets trading names.
    ids = {asset["name"]: asset["id"] for asset in release["assets"]}
    if any(type(i) is not int for i in ids.values()) or len(set(ids.values())) != len(ids):
        raise ValueError("invalid or duplicate release asset IDs")
    return version, names, json.dumps(ids, sort_keys=True, separators=(",", ":"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("homebrew", "npm", "recheck"))
    mode = parser.parse_args().mode
    tag = os.environ["RELEASE_TAG"]
    pushed = os.environ["GITHUB_EVENT_NAME"] == "push"
    version, names, asset_ids = check_release(tag, allow_prerelease=pushed and mode != "homebrew")

    if mode != "homebrew":
        commit = subprocess.check_output(
            ["git", "rev-parse", "--verify", f"refs/tags/{tag}^{{commit}}"], text=True
        ).strip()
        expected = os.environ.get("RELEASE_COMMIT" if mode == "recheck" else "EXPECTED_COMMIT")
        if (pushed or mode == "recheck") and commit != expected:
            raise ValueError("the release tag changed")
        subprocess.run(["scripts/release/verify-release-target.sh"], check=True,
                       env={**os.environ, "RELEASE_COMMIT": commit})
        if mode == "recheck":
            if asset_ids != os.environ["ASSET_IDS"]:
                raise ValueError("published assets changed since verification")
            return

    ROOT.mkdir()
    download = ["gh", "release", "download", tag, "--repo", REPO, "--dir", str(ROOT)]
    for name in [assets.MANIFEST_NAME] if mode == "homebrew" else names:
        download.extend(["--pattern", name])
    subprocess.run(download, check=True)

    manifest = ROOT / assets.MANIFEST_NAME
    # A tag run already has a proven manifest. Pin its contents before accepting
    # either format, including when every updater asset has been stripped.
    if mode == "homebrew" or pushed:
        if assets.sha256_file(manifest) != os.environ["MANIFEST_DIGEST"]:
            raise ValueError("published manifest differs from the verified release")
    if mode == "homebrew":
        entries, errors = assets.read_manifest(manifest)
        if errors or set(entries) != set(names) - {assets.MANIFEST_NAME}:
            raise ValueError("published assets differ from the verified Homebrew manifest")
        return

    _, errors = assets.validate(ROOT, version, include_desktop=True, write_manifest=False,
                                include_updater=desktop_updater.FEED in names)
    if errors:
        raise ValueError("; ".join(errors))
    for name in assets.canonical_assets(version):
        subprocess.run([
            "gh", "attestation", "verify", str(ROOT / name), "--repo", REPO,
            "--source-ref", f"refs/tags/{tag}", "--source-digest", commit,
            "--signer-workflow", f"{REPO}/.github/workflows/release.yml",
        ], check=True)
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
        print(f"commit={commit}", file=output)
        print(f"asset_ids={asset_ids}", file=output)


if __name__ == "__main__":
    main()
