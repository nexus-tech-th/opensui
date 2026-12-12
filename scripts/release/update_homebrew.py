"""Verify the rendered tap and optionally commit both files at the observed main HEAD."""

import argparse
import base64
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile

from render_homebrew import render_homebrew_tap
from validate_release_assets import MANIFEST_NAME, SEMVER_RE

TAP_REPO = "nexus-tech-th/homebrew-tap"
FILES = ("Formula/opensui.rb", "Casks/opensui.rb")


def stable_version(value):
    if not SEMVER_RE.fullmatch(value) or "-" in value:
        raise ValueError("expected a stable X.Y.Z version")
    return tuple(map(int, value.split(".")))


def plan_update(tag, tap, rendered, manifest):
    if not tag.startswith("v"):
        raise ValueError("expected a vX.Y.Z tag")
    version = tag[1:]
    target = stable_version(version)
    additions = []
    with tempfile.TemporaryDirectory() as directory:
        expected = Path(directory)
        render_homebrew_tap(version=version, checksums_path=manifest, out_dir=expected, include_cask=True)
        for name in FILES:
            source, dest = rendered / name, tap / name
            if any(p.is_symlink() for p in (rendered, source.parent, source, tap, dest.parent, dest)):
                raise ValueError(f"symlink in tap path {name}")
            data = source.read_bytes()
            if data != (expected / name).read_bytes():
                raise ValueError(f"{name} differs from the verified render")
            if dest.exists():
                current = dest.read_bytes()
                if current == data:
                    continue
                versions = re.findall(rb'^[ \t]*version\b.*$', current, re.MULTILINE)
                match = re.fullmatch(rb'version\s+"([^"]+)"', versions[0].strip()) if len(versions) == 1 else None
                if not match or stable_version(match[1].decode()) >= target:
                    raise ValueError(f"refusing unknown, conflicting or newer {name}")
            additions.append({"path": name, "contents": base64.b64encode(data).decode()})
    return additions


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--publish", action="store_true")
    args = parser.parse_args()
    tag = os.environ["RELEASE_TAG"]
    additions = plan_update(tag, Path("tap"), Path("dist/homebrew"), Path("release-assets") / MANIFEST_NAME)
    if not additions:
        print(f"Tap already matches {tag}")
        return
    if not args.publish:
        print(f"Would update {len(additions)} tap files for {tag}")
        return
    if not os.environ.get("GH_TOKEN"):
        raise ValueError("HOMEBREW_TAP_TOKEN is required")
    head = os.environ["TAP_HEAD"]
    if not re.fullmatch(r"[a-f0-9]{40}", head):
        raise ValueError("missing or invalid tap commit")

    # GitHub rejects the whole commit if main moved. No credential in git config or arguments.
    payload = {
        "query": """mutation($input: CreateCommitOnBranchInput!) {
            createCommitOnBranch(input: $input) { commit { oid } }
        }""",
        "variables": {"input": {
            "branch": {"repositoryNameWithOwner": TAP_REPO, "branchName": "main"},
            "expectedHeadOid": head,
            "message": {"headline": f"Update OpenSUI to {tag}"},
            "fileChanges": {"additions": additions},
        }},
    }
    subprocess.run(["gh", "api", "graphql", "--input", "-"], input=json.dumps(payload), text=True, check=True)


if __name__ == "__main__":
    main()
