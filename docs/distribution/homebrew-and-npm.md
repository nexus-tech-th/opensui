# Publishing Homebrew and npm

Both channels are off by default. Configure the repository variables in
`nexus-tech-th/opensui`. Tag runs wait for GitHub Release publication and the
published installer checks. Running **Release** manually never publishes.
Keep the release tag rules and environment approvals in place.

Every tag run and manual **Release** rehearsal checks `packages/cli/package.json`
before any channel can publish, even when npm is disabled. Set the launcher
version and all five native `optionalDependencies` to the exact Cargo release
version, without a leading `v` or version ranges. Packing checks the tagged
manifest again. Neither check rewrites it.

## Homebrew

1. Confirm that the publishing identity can commit to `main` under the branch
   rules of the [public Homebrew tap](https://github.com/nexus-tech-th/homebrew-tap).
2. In the OpenSUI `homebrew` environment, restrict deployments to release
   tags and store `HOMEBREW_TAP_TOKEN`. Use an expiring fine-grained token for
   **only** `nexus-tech-th/homebrew-tap` with **Contents: read and write**.
3. Set `ENABLE_HOMEBREW_PUBLISH=true`. A successful stable tag run compares
   the latest public checksum manifest with the one used for rendering and
   checks that its entries match the complete published asset list. Only the
   manifest is downloaded from the release, including for signed updates.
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

The workflows use [npm Trusted Publishing](https://docs.npmjs.com/trusted-publishers/)
with GitHub OIDC. Leave the repository variable `ENABLE_NPM_PUBLISH` unset
until setup is complete. No npm secret is required. The publish job runs on
GitHub-hosted Ubuntu with Node 24 and checks npm's minimum versions (Node
22.14.0 and npm 11.5.1). It runs npm in a clean directory without inherited
credentials. A failed OIDC exchange stops publication.

### Verify and pack an existing release

Run **Publish npm from a GitHub Release** on `main` with the latest published
stable tag, for example `v0.3.0`. Leave **publish** unchecked. The workflow
checks main ancestry, every asset against the published manifest and each
CLI archive's release-workflow attestation against the tag and commit.
It packages the tagged launcher without rebuilding binaries. The dry run
saves six tarballs as a one-day `npm-packages-<attempt>` artifact without
requesting OIDC or invoking `npm publish`.

The published filenames must match one of two complete sets, each with
`SHA256SUMS.txt`. Ordinary releases have five CLI archives and five desktop
installers. [Signed updater releases](../DESKTOP_UPDATER.md) add two macOS
app archives, five detached signatures and `latest.json`. For those releases,
the pack job verifies the archives, feed, signatures and signed filenames and
versions using only the repository variable `OPENSUI_UPDATER_PUBLIC_KEY`.
Keep the matching public key available for retries. The current updater
enable switch has no effect on repacking an existing release. Automatic tag
runs also require the exact manifest digest recorded during Homebrew rendering.

### One-time setup

1. Confirm you control the npm scope and have publish rights to **all six**
   public packages, including creation rights for any missing name.

   - `@opensui/cli-linux-x64` and `@opensui/cli-linux-arm64`
   - `@opensui/cli-darwin-x64` and `@opensui/cli-darwin-arm64`
   - `@opensui/cli-win32-x64` and `@opensui/cli`

2. **If a package does not exist**, it has no settings for a trusted
   publisher. A maintainer can [publish the first public version](https://docs.npmjs.com/creating-and-publishing-scoped-public-packages/)
   interactively with 2FA. This is a real release without npm CI provenance.
   [A published version cannot be reused](https://docs.npmjs.com/cli/commands/npm-publish/).
   Trusted Publishing can sign subsequent versions.

   - Download the reviewed dry-run artifact onto a trusted workstation.
     Extract it outside the checkout. Check each tarball against its
     `Packed` line in that run. The value after `sha512-` must match
     `openssl dgst -sha512 -binary FILE.tgz | openssl base64 -A`.
   - Use [interactive login](https://docs.npmjs.com/cli/commands/npm-login/)
     with `npm login --auth-type=web --registry=https://registry.npmjs.org/`.
     Keep the session in local user configuration only. Never commit an
     `.npmrc` or copy credentials to Actions.
   - For each approved first publication, run
     `npm publish ./FILE.tgz --access public --ignore-scripts --registry=https://registry.npmjs.org/`
     with the corresponding filename and complete the 2FA prompts.
     Publish the five native versions before the launcher. Stop on any
     integrity conflict. Run `npm logout --registry=https://registry.npmjs.org/`
     when finished.

3. Protect the GitHub environment named `npm` with required reviewers.
   Allow deployments only from protected release tags and, for manual
   publishing, protected `main`. Keep the repository public for
   [npm provenance](https://docs.npmjs.com/generating-provenance-statements/).
4. On npmjs.com, open **Settings → Trusted publishing** for **each package**.
   Add a GitHub Actions connection for each path you intend to use. Set
   owner `nexus-tech-th`, repository `opensui`, environment `npm` and allow
   direct `npm publish`. Stage-only access is insufficient. Leave separate
   dist-tag management disabled.

   | Path | Workflow filename to enter |
   | --- | --- |
   | Automatic tag push through the reusable workflow | `release.yml` |
   | Manual **Publish npm from a GitHub Release** on `main` | `publish-npm.yml` |

   npm validates the **caller** for reusable workflows. Enter the filename
   alone. Both the caller and the publishing job grant `id-token: write`.
   Create each connection close to its first real release. npm currently
   requires a successful publish within **two days** for each new connection.
   Recreate expired connections. A dry run or a retry that skips an existing
   version cannot validate a connection. After verifying setup, select
   **Require two-factor authentication and disallow tokens** on each package.

### Publish through GitHub Actions

Set `ENABLE_NPM_PUBLISH=true` to enable future tag releases and permit manual
publishing. For an existing release, repeat the manual run with **publish**
checked. Review the verification results before approving the `npm` deployment.

The job rechecks the tag and every published filename and asset ID after
approval. Removing the updater files, replacing an asset or swapping names
blocks publication. The job validates all six SHA-512 digests and public
registry entries before publishing.

Native packages go first and the launcher goes last. Stable versions advance
`latest` and tag prereleases advance `next`. For each pending package the
version must outrank both the current dist-tag and earlier versions in that
channel under SemVer. A newer version in the other channel alone does not
block publication. Manual npm provenance identifies the workflow on `main`,
while the binary attestations identify the original release commit.

A retry skips only byte-identical npm versions. A conflict stops the run
before any publish. Inspect failures before retrying and never replace a
release asset or move a tag to recover a package publication. Disable either
channel by clearing its enable variable.

With the locked desktop dependencies installed, run
`python3 -m unittest discover -s scripts/release -p 'test_*.py' -v`.
The integration tests use a disposable Tauri key, local installer fixtures
and simulated publication commands. PowerShell 7.1 or later on PATH enables
the Windows script checks.
