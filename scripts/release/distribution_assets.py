"""Check published GitHub Release inputs for Homebrew and npm distribution."""

import argparse
import json
import os
from pathlib import Path
import subprocess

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
    names = assets.canonical_assets(version, include_desktop=True) + [assets.MANIFEST_NAME]
    if sorted(asset["name"] for asset in release["assets"]) != sorted(names):
        raise ValueError("published asset names differ from the canonical release")
    # Replacing a release asset changes its ID, even if the filename stays the same.
    asset_ids = ",".join(sorted(str(int(asset["id"])) for asset in release["assets"]))
    return version, names, asset_ids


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

    if mode == "homebrew":
        if assets.sha256_file(ROOT / assets.MANIFEST_NAME) != os.environ["MANIFEST_DIGEST"]:
            raise ValueError("published manifest differs from the verified Homebrew render")
        return

    _, errors = assets.validate(ROOT, version, include_desktop=True, write_manifest=False)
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
