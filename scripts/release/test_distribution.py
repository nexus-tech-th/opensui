"""Offline distribution tests. Only npm pack runs for real, with scripts and network disabled."""

import base64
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
        original = manifest.read_bytes()
        manifest.write_text(original.decode().replace(self.version, "9.8.7"))
        bad = subprocess.run([*cmd, "pack"], cwd=self.root, env=env, capture_output=True)
        self.assertNotEqual(bad.returncode, 0)
        self.assertIn(b"wrong release version", bad.stderr)
        manifest.write_bytes(original)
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

        self.check_mock_publication(env, integrity, cmd[1])

    def check_mock_publication(self, env, integrity, script):
        # No real npm on PATH and no HTTP client in the publication process.
        (self.root / "npm").write_text('#!/bin/sh\necho "$*" >> calls\n')
        (self.root / "npm").chmod(0o755)
        (self.root / "stub.mjs").write_text("""
          globalThis.fetch = async (url) => {
            const name = decodeURIComponent(new URL(url).pathname.slice(1));
            const integrity = JSON.parse(process.env.EXISTING)[name];
            const versions = { [process.env.RELEASE_TAG.slice(1)]: { dist: { integrity } } };
            return { status: integrity ? 200 : 404, ok: true, json: async () => ({name, versions}) };
          };
        """)
        env.update(PATH=str(self.root), NODE_AUTH_TOKEN="test-only", PACKAGE_INTEGRITY=json.dumps(integrity))
        publish = [NODE, "--import", "./stub.mjs", script, "publish"]
        log = self.root / "calls"
        env["EXISTING"] = json.dumps({"@opensui/cli": "different"})
        result = subprocess.run(publish, cwd=self.root, env=env, capture_output=True)
        self.assertIn(b"conflicting publication", result.stderr)
        self.assertFalse(log.exists())
        bad = {**env, "PACKAGE_INTEGRITY": json.dumps({**integrity, "@opensui/cli": "different"})}
        result = subprocess.run(publish, cwd=self.root, env=bad, capture_output=True)
        self.assertIn(b"tarball changed", result.stderr)
        self.assertFalse(log.exists())
        skipped = "@opensui/cli-linux-x64"
        env["EXISTING"] = json.dumps({skipped: integrity[skipped]})
        subprocess.run(publish, cwd=self.root, env=env, check=True)
        calls = log.read_text().splitlines()
        self.assertEqual(len(calls), 5)
        self.assertTrue(calls[-1].endswith(f"/opensui-cli-{self.version}.tgz"))
        self.assertTrue(all("--provenance --access public" in args and "cli-linux-x64" not in args
                            and "test-only" not in args for args in calls))
