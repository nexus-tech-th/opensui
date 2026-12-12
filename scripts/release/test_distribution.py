"""Offline distribution tests. Only npm pack runs for real, with scripts and network disabled."""

import base64
import hashlib
import io
import json
import os
import platform
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import unittest
from unittest.mock import patch
import zipfile

import desktop_updater
import distribution_assets as distribution
import render_homebrew
import update_homebrew
import validate_release_assets as assets
from test_validate_release_assets import dmg_bytes

REPO = Path(__file__).resolve().parents[2]
NODE = shutil.which("node")


class DistributionFixture(unittest.TestCase):
    version = "0.3.0"

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.tag = f"v{self.version}"
        self.assets = self.root / "release-assets"
        self.assets.mkdir()
        self.manifest = self.assets / assets.MANIFEST_NAME
        self.rendered = self.root / "dist/homebrew"
        self.tap = self.root / "tap"
        self.tap.mkdir()
        for name in assets.canonical_assets(self.version, include_desktop=True):
            path = self.assets / name
            if name.endswith(".zip"):
                with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as archive:
                    archive.writestr("opensui.exe", b"MZ test cli")
            elif name.endswith(".tar.gz"):
                with tarfile.open(path, "w:gz") as archive:
                    payload = f"#!/bin/sh\necho {name}\n".encode()
                    info = tarfile.TarInfo("opensui")
                    info.mode, info.size = 0o755, len(payload)
                    archive.addfile(info, io.BytesIO(payload))
            else:
                path.write_bytes({
                    ".dmg": dmg_bytes(), ".exe": b"MZ", ".deb": b"!<arch>\n", ".AppImage": b"\x7fELF",
                }[path.suffix])
        _, errors = assets.validate(self.assets, self.version, True, True)
        self.assertEqual(errors, [])
        self.release = {
            "tag_name": self.tag, "draft": False, "prerelease": False, "published_at": "2026-12-01",
            "assets": [{"name": path.name, "id": i} for i, path in enumerate(self.assets.iterdir())],
        }


class DistributionTests(DistributionFixture):
    def test_manifest_attestation_and_installer_gates_before_distribution(self):
        workflow = (REPO / ".github/workflows/release.yml").read_text()
        attest = workflow.split("\n  attest-release:\n")[1].split("\n  render-homebrew:\n")[0]
        self.assertIn("name: canonical-release-assets", attest)
        self.assertIn("subject-checksums: release-assets/SHA256SUMS.txt", attest)
        publish = workflow.split("\n  publish-release:\n")[1].split("\n  post-publish-verify:\n")[0]
        for gate in ("attest-release", "test-install-linux", "test-install-macos", "test-install-windows"):
            self.assertIn(f"needs.{gate}.result == 'success'", publish)
        self.assertIn("INCLUDE_UPDATER: ${{ needs.build-web-ui.outputs.include_updater }}", publish)
        self.assertIn("OPENSUI_UPDATER_PUBLIC_KEY: ${{ needs.build-web-ui.outputs.updater_public_key }}", publish)
        self.assertIn("uses: ./.github/workflows/release-verify.yml", workflow)
        brew = workflow.split("\n  publish-homebrew:\n")[1].split("\n  publish-npm:\n")[0]
        self.assertIn("publish-release, post-publish-verify]", brew)
        self.assertIn("vars.ENABLE_HOMEBREW_PUBLISH == 'true'", brew)
        self.assertIn("environment: homebrew", brew)
        self.assertIn("contents: read", brew)
        self.assertNotIn("contents: write", brew)
        self.assertNotIn("TAURI_", brew)
        self.assertIn("MANIFEST_DIGEST: ${{ needs.render-homebrew.outputs.manifest_digest }}", brew)
        self.assertLess(brew.index("distribution_assets.py homebrew"), brew.index("secrets.HOMEBREW_TAP_TOKEN"))
        self.assertEqual(brew.count("secrets."), 1)

    def test_only_exact_ordinary_and_signed_sets_are_accepted(self):
        ordinary = [item["name"] for item in self.release["assets"]]
        extra = desktop_updater.extra_assets(self.version)
        signed = ordinary + extra
        with patch.object(subprocess, "check_output") as gh:
            def check(names):
                items = [{"name": name, "id": i} for i, name in enumerate(names)]
                gh.return_value = json.dumps({**self.release, "assets": items})
                return distribution.check_release(self.tag)[1]

            for names in (ordinary, signed):
                self.assertCountEqual(check(reversed(names)), names)
                for name in names:
                    with self.subTest(missing=name), self.assertRaises(ValueError):
                        check([item for item in names if item != name])
                for more in (names[:1], ["updater.pub"], ["latest.json"], extra[:1]):
                    with self.subTest(added=more), self.assertRaises(ValueError):
                        check(names + more)
            for replacement in (extra[0], "latest.json.sig", extra[1].replace(self.version, "9.9.9")):
                with self.subTest(replacement=replacement), self.assertRaises(ValueError):
                    check([replacement, *signed[1:]])

    def test_rejects_noncanonical_unpublished_or_stale_releases(self):
        with patch.object(subprocess, "check_output") as gh:
            for tag in ("v1.0.0-rc.1", "v01.0.0", "v1.2.3/../bad", "1.2.3", self.tag + "\n"):
                with self.assertRaises(ValueError):
                    distribution.check_release(tag)
            gh.assert_not_called()
            for field, value in (("tag_name", "v8.8.8"), ("draft", True), ("prerelease", True),
                                 ("published_at", None), ("assets", self.release["assets"][:-1])):
                gh.return_value = json.dumps({**self.release, field: value})
                with self.assertRaises(ValueError):
                    distribution.check_release(self.tag)

    def test_verified_download_requires_each_cli_attestation_and_exact_manifest(self):
        output = self.root / "output"
        commit = "a" * 40
        with patch.dict(os.environ, {"RELEASE_TAG": self.tag, "GITHUB_EVENT_NAME": "workflow_dispatch",
                                     "GITHUB_OUTPUT": str(output)}, clear=True), \
             patch("sys.argv", ["distribution_assets.py", "npm"]), \
             patch.object(distribution, "ROOT", self.root / "download"), \
             patch.object(subprocess, "check_output", side_effect=[json.dumps(self.release), commit] * 3), \
             patch.object(subprocess, "run") as run:
            def download(command, **kwargs):
                if command[:3] == ["gh", "release", "download"]:
                    shutil.copytree(self.assets, distribution.ROOT, dirs_exist_ok=True)
                if command[:3] == ["gh", "attestation", "verify"] and reject:
                    raise subprocess.CalledProcessError(1, command)

            run.side_effect = download
            reject = True
            with self.assertRaises(subprocess.CalledProcessError):
                distribution.main()
            self.assertFalse(output.exists())
            shutil.rmtree(distribution.ROOT)
            reject = False
            run.reset_mock()
            distribution.main()
            self.assertIn(f"commit={commit}\n", output.read_text())
            proofs = [call.args[0] for call in run.call_args_list if call.args[0][:2] == ["gh", "attestation"]]
            self.assertEqual([Path(cmd[3]).name for cmd in proofs], assets.canonical_assets(self.version))
            self.assertTrue(all(commit in cmd and f"refs/tags/{self.tag}" in cmd for cmd in proofs))
            shutil.rmtree(distribution.ROOT)
            self.manifest.write_text(self.manifest.read_text().replace("  opensui-", "  bad-"))
            with self.assertRaisesRegex(ValueError, "manifest|SHA256SUMS"):
                distribution.main()

    def test_changed_manifest_or_replaced_assets_fail_closed(self):
        env = {"RELEASE_TAG": self.tag, "GITHUB_EVENT_NAME": "push", "RELEASE_COMMIT": "a" * 40,
               "ASSET_IDS": "different", "MANIFEST_DIGEST": "0" * 64}
        with patch.dict(os.environ, env, clear=True), \
             patch.object(distribution, "ROOT", self.root / "download"), \
             patch.object(subprocess, "check_output", side_effect=[json.dumps(self.release)] * 2 + ["a" * 40]), \
             patch.object(subprocess, "run") as run:
            run.side_effect = lambda *args, **kwargs: shutil.copy(self.manifest, distribution.ROOT)
            with patch("sys.argv", ["distribution_assets.py", "homebrew"]), \
                 self.assertRaisesRegex(ValueError, "manifest differs"):
                distribution.main()
            run.side_effect = None
            with patch("sys.argv", ["distribution_assets.py", "recheck"]), \
                 self.assertRaisesRegex(ValueError, "assets changed"):
                distribution.main()

    def test_tap_only_changes_two_verified_paths_and_rejects_drift(self):
        render_homebrew.render_homebrew_tap(version=self.version, checksums_path=self.manifest, out_dir=self.rendered)
        (self.rendered / "unrelated.rb").write_text("ignore")

        def plan():
            return update_homebrew.plan_update(self.tag, self.tap, self.rendered, self.manifest)

        additions = plan()
        self.assertEqual([item["path"] for item in additions], list(update_homebrew.FILES))
        for item in additions:
            dest = self.tap / item["path"]
            dest.parent.mkdir()
            dest.write_bytes(base64.b64decode(item["contents"]))
        self.assertEqual(plan(), [])
        for file in update_homebrew.FILES:
            dest = self.tap / file
            for version in ("99.0.0", self.version, "0.1.0-rc.1", "unknown"):
                dest.write_text(f'  version "{version}"\n')
                with self.assertRaises(ValueError):
                    plan()
            dest.write_text('  version "0.0.0"\n')
            self.assertEqual([item["path"] for item in plan()], [file])
            dest.unlink()
            dest.symlink_to(self.rendered / file)
            with self.assertRaisesRegex(ValueError, "symlink"):
                plan()
            dest.unlink()
            shutil.copy(self.rendered / file, dest)
        (self.rendered / "Casks/opensui.rb").write_text("unexpected Ruby")
        with self.assertRaisesRegex(ValueError, "verified render"):
            plan()

    def test_tap_no_write_without_explicit_publish_and_expected_head(self):
        with patch.dict(os.environ, {"RELEASE_TAG": self.tag, "GH_TOKEN": "test-only", "TAP_HEAD": "a" * 40}, clear=True), \
             patch.object(update_homebrew, "plan_update", return_value=[{"path": "Formula/opensui.rb"}]), \
             patch.object(subprocess, "run") as gh:
            with patch("sys.argv", ["update_homebrew.py"]):
                update_homebrew.main()
                gh.assert_not_called()
            with patch("sys.argv", ["update_homebrew.py", "--publish"]):
                update_homebrew.main()
            self.assertEqual(gh.call_count, 1)
            self.assertNotIn("test-only", str(gh.call_args))
            data = json.loads(gh.call_args.kwargs["input"])["variables"]["input"]
            self.assertEqual(data["expectedHeadOid"], "a" * 40)
            self.assertEqual(data["branch"], {"repositoryNameWithOwner": "nexus-tech-th/homebrew-tap",
                                               "branchName": "main"})


class NpmTests(DistributionFixture):
    version = json.loads((REPO / "packages/cli/package.json").read_text())["version"]

    def test_resolve_release_checks_launcher_even_when_npm_is_disabled(self):
        # Ensure resolution reads the supplied release tree, not the tooling checkout.
        version = "1.2.3-rc.2"
        tag = f"v{version}"
        (self.root / "Cargo.toml").write_text(f'[workspace.package]\nversion = "{version}"\n')
        notes = self.root / f"docs/releases/{tag}.md"
        notes.parent.mkdir(parents=True)
        notes.touch()
        manifest = self.root / "packages/cli/package.json"
        manifest.parent.mkdir(parents=True)
        launcher = json.loads((REPO / "packages/cli/package.json").read_text())
        pins = {name: version for name in launcher["optionalDependencies"]}
        launcher.update(version=version, optionalDependencies=pins)
        for event, ref, name in (("push", f"refs/tags/{tag}", tag), ("workflow_dispatch", "refs/heads/main", "main")):
            command = [REPO / "scripts/release/resolve-release.sh", event, ref, name, self.root]
            env = {"PATH": os.environ["PATH"], "ENABLE_NPM_PUBLISH": "false"}
            manifest.write_text(json.dumps(launcher))
            self.assertIn(f"version={version}\n", subprocess.check_output(command, env=env, text=True))
            for changes in [
                {"version": "1.2.3"},
                {"optionalDependencies": {**pins, "@opensui/cli-darwin-arm64": "1.2.3-rc.1"}},
                {"optionalDependencies": {**pins, "@opensui/cli-win32-x64": f"^{version}"}},
                {"optionalDependencies": {k: v for k, v in pins.items() if k != "@opensui/cli-linux-x64"}},
                {"optionalDependencies": {**pins, "@opensui/unexpected": version}},
            ]:
                with self.subTest(event=event, changes=changes):
                    original = json.dumps({**launcher, **changes})
                    manifest.write_text(original)
                    result = subprocess.run(command, env=env, capture_output=True, text=True)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn("wrong release version" if "version" in changes else "launcher must pin", result.stderr)
                    self.assertEqual(result.stdout, "")
                    self.assertEqual(manifest.read_text(), original)

    def test_workflow_limits_oidc_to_opted_in_publication(self):
        workflows = REPO / ".github/workflows"
        release = (workflows / "release.yml").read_text()
        caller = release.split("\n  publish-npm:\n")[1].split("\n  publish-docker:\n")[0]
        workflow = (workflows / "publish-npm.yml").read_text()
        pack, publish = workflow.split("\n  publish:\n")
        self.assertIn("needs: [build-web-ui, render-homebrew, publish-release, post-publish-verify]", caller)
        self.assertIn("manifest_digest: ${{ needs.render-homebrew.outputs.manifest_digest }}", caller)
        self.assertIn("uses: ./.github/workflows/publish-npm.yml", caller)
        self.assertIn("github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v')", caller)
        self.assertIn("vars.ENABLE_NPM_PUBLISH == 'true'", caller)
        self.assertIn("publish: true", caller)
        self.assertNotRegex(caller + workflow, r"secrets[.:]|NPM_TOKEN|NODE_AUTH_TOKEN|registry-url:")
        self.assertIn("type: boolean\n        default: false", pack)
        self.assertIn("github.event_name == 'workflow_dispatch' && github.ref == 'refs/heads/main'", pack)
        self.assertIn("github.ref == format('refs/tags/{0}', inputs.tag)", pack)
        self.assertIn("distribution_assets.py npm", pack)
        self.assertIn("OPENSUI_UPDATER_PUBLIC_KEY: ${{ vars.OPENSUI_UPDATER_PUBLIC_KEY }}", pack)
        self.assertIn("MANIFEST_DIGEST: ${{ inputs.manifest_digest }}", pack)
        self.assertIn("asset_ids: ${{ steps.source.outputs.asset_ids }}", pack)
        self.assertIn('git archive "$RELEASE_COMMIT" packages/cli', pack)
        self.assertIn("npm_packages.mjs pack", pack)
        self.assertNotIn("id-token:", pack)
        self.assertNotIn("npm_packages.mjs publish", pack)
        self.assertIn("if: github.event_name == 'workflow_dispatch' || (inputs.publish && "
                      "vars.ENABLE_NPM_PUBLISH == 'true')", pack)
        self.assertIn("path: dist/packed/*.tgz", pack)
        self.assertIn("if: inputs.publish && vars.ENABLE_NPM_PUBLISH == 'true'", publish)
        for job in (pack, publish):
            self.assertIn("runs-on: ubuntu-24.04", job)
            self.assertIn("node-version: 24", job)
            self.assertIn("package-manager-cache: false", job)
        for job in (caller, publish):
            self.assertIn("id-token: write", job)
        self.assertIn("needs: pack", publish)
        self.assertIn("environment: npm", publish)
        self.assertIn("ASSET_IDS: ${{ needs.pack.outputs.asset_ids }}", publish)
        self.assertIn("artifact-ids: ${{ needs.pack.outputs.artifact }}", publish)
        self.assertIn("PACKAGE_INTEGRITY: ${{ needs.pack.outputs.integrity }}", publish)
        self.assertIn("ENABLE_NPM_PUBLISH: ${{ vars.ENABLE_NPM_PUBLISH }}", publish)
        self.assertIn("NPM_PUBLISH_REQUESTED: ${{ inputs.publish }}", publish)
        self.assertLess(publish.index("distribution_assets.py recheck"), publish.index("npm_packages.mjs publish"))

    def test_real_npm_generator_pack_and_mock_publication(self):
        env = {"HOME": str(self.root), "PATH": os.environ["PATH"], "RELEASE_TAG": self.tag,
               "GITHUB_OUTPUT": str(self.root / "output"), "npm_config_offline": "true",
               "npm_config_update_notifier": "false", "npm_config_userconfig": os.devnull}
        launcher = self.root / "dist/source/packages/cli"
        shutil.copytree(REPO / "packages/cli", launcher, ignore=shutil.ignore_patterns("node_modules"))
        cmd = [NODE, REPO / "scripts/release/npm_packages.mjs"]
        subprocess.run([NODE, REPO / "scripts/generate-npm-platform-pkgs.mjs", "--version", self.tag,
                        "--artifacts-dir", self.assets, "--out-dir", "dist/npm"], cwd=self.root, env=env, check=True)
        manifest = launcher / "package.json"
        original = manifest.read_text()
        for changes, error in [
            ({"version": "9.8.7"}, b"wrong release version"),
            ({"repository": {"url": "https://example.com/fork.git"}}, b"wrong repository"),
            ({"private": True}, b"private package"),
            ({"optionalDependencies": {}}, b"launcher must pin"),
        ]:
            with self.subTest(changes=changes):
                manifest.write_text(json.dumps({**json.loads(original), **changes}))
                bad = subprocess.run([*cmd, "pack"], cwd=self.root, env=env, capture_output=True)
                self.assertNotEqual(bad.returncode, 0)
                self.assertIn(error, bad.stderr)
        manifest.write_text(original)
        subprocess.run([*cmd, "pack"], cwd=self.root, env=env, check=True)
        integrity = json.loads(Path(env["GITHUB_OUTPUT"]).read_text().split("=", 1)[1])
        self.assertEqual(len(integrity), 6)
        modules = self.root / "node_modules"
        (modules / "@opensui").mkdir(parents=True)
        for file in (self.root / "dist/packed").glob("*.tgz"):
            with tarfile.open(file) as archive:
                package = json.load(archive.extractfile("package/package.json"))
                self.assertEqual(package["version"], self.version)
                self.assertIn(package["name"], integrity)
                self.assertEqual(package["repository"]["url"], "https://github.com/nexus-tech-th/opensui.git")
                self.assertEqual(package["publishConfig"], {"access": "public"})
                if package["name"] == "@opensui/cli":
                    self.assertEqual(package["optionalDependencies"],
                                     {name: self.version for name in integrity if name != "@opensui/cli"})
                else:
                    binary = "opensui.exe" if package["os"] == ["win32"] else "opensui"
                    self.assertTrue(archive.getmember("package/bin/" + binary).mode & 0o111)
                archive.extractall(self.root, filter="data")
                (self.root / "package").rename(modules / package["name"])

        if platform.system() == "Linux" and platform.machine() in ("x86_64", "aarch64"):
            result = subprocess.check_output(
                [NODE, modules / "@opensui/cli/bin/opensui.js", "--version"],
                env={**env, "OPENSUI_INSTALL_BASE_URL": "http://127.0.0.1:1"}, text=True,
            )
            self.assertEqual(result.strip(), f"opensui-{self.tag}-{platform.machine()}-unknown-linux-gnu.tar.gz")

        self.check_mock_publication(integrity)

    def mock_publisher(self, tag, integrity):
        # No real npm on PATH and no HTTP client in the publication process.
        npm = self.root / "npm"
        npm.write_text("""#!/bin/sh
set -eu
root=${0%/*}
[ "$HOME" = "$PWD" ] && [ "$HOME" != "$root" ] && [ "$2" = "--prefix" ] && [ "$3" = "$PWD" ] || exit 10
[ -z "${NODE_AUTH_TOKEN-}${NPM_TOKEN-}${NPM_ID_TOKEN-}${SIGSTORE_ID_TOKEN-}" ] || exit 11
[ -z "${npm_config_userconfig-}${NPM_CONFIG_GLOBALCONFIG-}${npm_config_registry-}" ] || exit 12
[ "$ACTIONS_ID_TOKEN_REQUEST_TOKEN" = "oidc-test" ] && [ -n "$ACTIONS_ID_TOKEN_REQUEST_URL" ] || exit 13
[ "$GITHUB_ACTIONS" = "true" ] && [ -n "$GITHUB_WORKFLOW_REF" ] && [ -n "$GITHUB_SHA" ] || exit 14
if [ "$1" = "--version" ]; then
    read -r version < "$root/npm-version"
    echo "$version"
    exit 0
fi
[ "$1" = "publish" ] || exit 15
echo "$*" >> "$root/calls"
[ ! -f "$root/fail-exchange" ]
""")
        npm.chmod(0o755)
        (self.root / "stub.mjs").write_text("""
          if (process.env.OLD_NODE) Object.defineProperty(process.versions, "node", { value: "22.13.1" });
          globalThis.fetch = async (url) => {
            if (new URL(url).origin !== "https://registry.npmjs.org") throw Error("wrong registry");
            const name = decodeURIComponent(new URL(url).pathname.slice(1));
            if (name === process.env.MISSING) return { status: 404, ok: false };
            const integrity = JSON.parse(process.env.EXISTING)[name];
            const metadata = JSON.parse(process.env.REGISTRY ?? "{}")[name] ?? {};
            const versions = metadata.versions ?? {};
            if (integrity) versions[process.env.RELEASE_TAG.slice(1)] = { dist: { integrity } };
            return { status: 200, ok: true, json: async () => ({name, ...metadata, versions}) };
          };
        """)
        repo = "nexus-tech-th/opensui"
        self.publish_env = {
            "PATH": str(self.root), "HOME": str(self.root), "RELEASE_TAG": tag,
            "PACKAGE_INTEGRITY": json.dumps(integrity), "EXISTING": "{}",
            "ENABLE_NPM_PUBLISH": "true", "NPM_PUBLISH_REQUESTED": "true",
            "GITHUB_ACTIONS": "true", "RUNNER_ENVIRONMENT": "github-hosted",
            "GITHUB_REPOSITORY": repo, "GITHUB_SHA": "a" * 40,
            "GITHUB_EVENT_NAME": "push", "GITHUB_REF": f"refs/tags/{tag}",
            "GITHUB_WORKFLOW_REF": f"{repo}/.github/workflows/release.yml@refs/tags/{tag}",
            "ACTIONS_ID_TOKEN_REQUEST_URL": "https://example.invalid/oidc",
            "ACTIONS_ID_TOKEN_REQUEST_TOKEN": "oidc-test",
        }
        self.publish = [NODE, "--import", "./stub.mjs", REPO / "scripts/release/npm_packages.mjs", "publish"]
        self.log = self.root / "calls"
        self.npm_version = self.root / "npm-version"
        self.npm_version.write_text("11.5.1\n")

    def rejected(self, error, *args, **overrides):
        result = subprocess.run([*self.publish, *args], cwd=self.root,
                                env={**self.publish_env, **overrides}, capture_output=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(error, result.stderr)
        self.assertNotIn(b"oidc-test", result.stderr)
        self.assertFalse(self.log.exists())

    def test_publish_requires_opt_in_and_github_oidc(self):
        self.mock_publisher("v0.3.0", {})
        for key in ("ENABLE_NPM_PUBLISH", "NPM_PUBLISH_REQUESTED"):
            for value in ("", "false", "off"):
                with self.subTest(key=key, value=value):
                    self.rejected(b"explicitly requested", **{key: value})
        self.rejected(b"dry run", npm_config_dry_run="true")
        self.rejected(b"expected only pack or publish", "--dry-run")
        for key, value in (("GITHUB_ACTIONS", "false"), ("RUNNER_ENVIRONMENT", "self-hosted"),
                           ("GITHUB_REPOSITORY", "other/fork"), ("ACTIONS_ID_TOKEN_REQUEST_URL", ""),
                           ("ACTIONS_ID_TOKEN_REQUEST_TOKEN", "")):
            with self.subTest(key=key):
                self.rejected(b"GitHub-hosted Actions", NODE_AUTH_TOKEN="must-not-work", **{key: value})
        self.rejected(b"ref or event", GITHUB_EVENT_NAME="workflow_dispatch", GITHUB_REF="refs/heads/topic")
        self.rejected(b"ref or event", GITHUB_EVENT_NAME="push", GITHUB_REF="refs/tags/v1.2.3")
        self.rejected(b"requires Node.js >= 22.14.0", OLD_NODE="true")
        self.npm_version.write_text("11.5.0\n")
        self.rejected(b"requires npm >= 11.5.1")

    def mock_tarballs(self, tag):
        packed = self.root / "dist/packed"
        packed.mkdir(parents=True, exist_ok=True)
        names = [*json.loads((REPO / "packages/cli/package.json").read_text())["optionalDependencies"], "@opensui/cli"]
        integrity = {}
        for name in names:
            file = packed / f"{name[1:].replace('/', '-')}-{tag[1:]}.tgz"
            file.write_bytes(name.encode())
            integrity[name] = "sha512-" + base64.b64encode(hashlib.sha512(file.read_bytes()).digest()).decode()
        self.mock_publisher(tag, integrity)
        return integrity

    def test_prerelease_is_tag_only_and_uses_next(self):
        self.mock_tarballs("v0.3.0-rc.1")
        self.rejected(b"ref or event", GITHUB_EVENT_NAME="workflow_dispatch", GITHUB_REF="refs/heads/main")
        subprocess.run(self.publish, cwd=self.root, env=self.publish_env, check=True)
        calls = self.log.read_text().splitlines()
        self.assertEqual(len(calls), 6)
        self.assertTrue(all("--tag next " in args for args in calls))

    def test_newer_versions_on_last_package_stop_all_publication(self):
        for candidate, newer in [
            ("0.3.0", "0.10.0"),
            ("0.3.0-rc.2", "0.4.0-rc.1"),
            ("0.3.0-rc.2", "0.3.0-rc.10"),
            ("0.3.0-rc.2", "0.3.0-rc.2.0"),
            ("0.3.0-rc.2", "0.3.0-rc.A"),
            ("0.3.0-rc.Z", "0.3.0-rc.a"),
            ("0.3.0-rc10", "0.3.0-rc2"),
        ]:
            with self.subTest(candidate=candidate, newer=newer):
                self.mock_tarballs("v" + candidate)
                self.rejected(b"refusing to downgrade",
                              REGISTRY=json.dumps({"@opensui/cli": {"versions": {newer: {}}}}))

    def test_active_dist_tag_protects_against_stale_version_lists(self):
        self.mock_tarballs("v0.3.0-rc.2")
        for newer in ("0.3.0-rc.10", "0.3.0"):
            with self.subTest(newer=newer):
                self.rejected(b"refusing to downgrade",
                              REGISTRY=json.dumps({"@opensui/cli": {"dist-tags": {"next": newer}}}))
        for tags in ({"next": "unknown"}, {"next": "0.3.0-rc.02"}, None):
            with self.subTest(tags=tags):
                self.rejected(b"invalid", REGISTRY=json.dumps({"@opensui/cli": {"dist-tags": tags}}))

    def test_channels_advance_independently_and_identical_retries_do_nothing(self):
        for candidate, latest, next_version in [
            ("0.3.0-rc.10", "1.0.0", "0.3.0-rc.2"),
            ("0.3.0", "0.2.0", "1.0.0-rc.1"),
        ]:
            with self.subTest(candidate=candidate):
                integrity = self.mock_tarballs("v" + candidate)
                metadata = {"dist-tags": {"latest": latest, "next": next_version},
                            "versions": {latest: {}, next_version: {}}}
                env = {**self.publish_env, "REGISTRY": json.dumps({"@opensui/cli": metadata})}
                subprocess.run(self.publish, cwd=self.root, env=env, check=True)
                self.assertEqual(len(self.log.read_text().splitlines()), 6)
                self.log.unlink()
                subprocess.run(self.publish, cwd=self.root, env={**env, "EXISTING": json.dumps(integrity)}, check=True)
                self.assertFalse(self.log.exists())

    def check_mock_publication(self, integrity):
        self.mock_publisher(self.tag, integrity)
        env, publish, log = self.publish_env, self.publish, self.log
        if "-" not in self.version:
            env.update(GITHUB_EVENT_NAME="workflow_dispatch", GITHUB_REF="refs/heads/main",
                       GITHUB_WORKFLOW_REF="nexus-tech-th/opensui/.github/workflows/publish-npm.yml@refs/heads/main")
        self.rejected(b"bootstrap", MISSING="@opensui/cli")
        self.rejected(b"conflicting publication", EXISTING=json.dumps({"@opensui/cli": "different"}))
        self.rejected(b"tarball changed", PACKAGE_INTEGRITY=json.dumps({**integrity, "@opensui/cli": "different"}))

        subprocess.run(publish, cwd=self.root, env=env, check=True)
        calls = log.read_text().splitlines()
        self.assertEqual(len(calls), 6)
        self.assertTrue(calls[-1].endswith(f"/opensui-cli-{self.version}.tgz"))
        self.assertTrue(all("--ignore-scripts --provenance --access public --registry https://registry.npmjs.org/"
                            in args and "oidc-test" not in args for args in calls))
        if "-" not in self.version:
            self.assertTrue(all("--tag" not in args for args in calls))
        log.unlink()

        # Neither a failed exchange nor inherited npm configuration can select a token.
        (self.root / ".npmrc").write_text("@opensui:registry=https://example.invalid/\n")
        env.update(npm_config_userconfig=str(self.root / ".npmrc"),
                   NODE_AUTH_TOKEN="unused", NPM_TOKEN="unused", NPM_ID_TOKEN="unused", SIGSTORE_ID_TOKEN="unused",
                   NPM_CONFIG_GLOBALCONFIG=str(self.root / ".npmrc"), npm_config_registry="https://example.invalid/")
        fail = self.root / "fail-exchange"
        fail.touch()
        result = subprocess.run(publish, cwd=self.root, env=env, capture_output=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(len(log.read_text().splitlines()), 1)
        log.unlink()
        fail.unlink()
        skipped = "@opensui/cli-linux-x64"
        env["EXISTING"] = json.dumps({skipped: integrity[skipped]})
        subprocess.run(publish, cwd=self.root, env=env, check=True)
        calls = log.read_text().splitlines()
        self.assertEqual(len(calls), 5)
        self.assertTrue(calls[-1].endswith(f"/opensui-cli-{self.version}.tgz"))
        self.assertTrue(all("cli-linux-x64" not in args and "unused" not in args for args in calls))
