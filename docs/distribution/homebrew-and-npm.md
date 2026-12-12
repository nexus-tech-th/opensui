# Publishing Homebrew and npm

Both channels are off by default. Configure the repository variables in
`nexus-tech-th/opensui`. Tag runs wait for GitHub Release publication and the
published installer checks. Running **Release** manually never publishes.
Keep the release tag rules and environment approvals in place.

## Homebrew

1. Initialize the public `nexus-tech-th/homebrew-tap` repository with a `main`
   branch. A README is enough. Allow the publishing identity to commit to
   `main` under the tap's branch rules.
2. In the OpenSUI `homebrew` environment, restrict deployments to release
   tags and store `HOMEBREW_TAP_TOKEN`. Use an expiring fine-grained token for
   **only** `nexus-tech-th/homebrew-tap` with **Contents: read and write**.
3. Set `ENABLE_HOMEBREW_PUBLISH=true`. A successful stable tag run compares
   the latest public checksum manifest with the one used for rendering.
   It checks both artifact files against a fresh render and commits only
   `Formula/opensui.rb` and `Casks/opensui.rb` together. Identical files need
   no change. A newer, unparseable or conflicting same-version file blocks
   the update. If `main` moves during publication, inspect the change and
   rerun the failed job.

For a release that predates automation, use the original successful tag
run's `homebrew-tap` artifact. Compare both files with a
[render](../../packaging/homebrew/README.md) from the verified published
manifest, then review and commit those two paths through the tap's normal
process. The repository templates have placeholder checksums.

## npm

1. Confirm publishing rights to the public `@opensui` scope for `cli` and
   `cli-{linux-x64,linux-arm64,darwin-x64,darwin-arm64,win32-x64}`. For a
   first publish the credential must allow package creation. Configure
   `NPM_TOKEN` for noninteractive publishing with the minimum scope and
   expiry. Prefer the `npm` environment with required reviewers and deployment
   access limited to release tags and `main`. A repository secret also works.
2. For **an existing release such as v0.3.0**, run **Publish npm from a GitHub
   Release** on `main` with the latest published stable tag. Leave **publish**
   unchecked for verification and offline packing only. The workflow checks
   main ancestry, all ten assets against the published manifest and each CLI
   archive's release-workflow attestation against the tag and commit. It
   packages the tagged launcher without rebuilding binaries or changing tags.
3. Set `ENABLE_NPM_PUBLISH=true` and repeat with **publish** checked to publish.
   This also enables future tag runs. Prereleases from tag runs use `next`.
   Both paths publish with npm provenance. For a manual run, npm provenance
   identifies the dispatch workflow on `main`, and the binary attestations
   identify the original release commit.

A retry skips only byte-identical npm versions. A conflict stops the run
before any publish. Inspect failures before retrying and never replace a
release asset or move a tag to recover a package publication. Disable either
channel by clearing its enable variable.

Run the offline checks with `python3 -m unittest discover -s scripts/release -p 'test_distribution.py' -v`.
