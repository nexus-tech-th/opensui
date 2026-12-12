"""Run ordinary and updater releases through the distribution scripts, entirely offline."""

from functools import partial
import http.server
import json
import os
from pathlib import Path
import shutil
import subprocess
import threading
import unittest
from unittest.mock import patch

import desktop_updater as updater
import distribution_assets as distribution
import render_homebrew
import update_homebrew
import validate_release_assets as assets
from test_desktop_updater import PUBLIC, TEST_PUBLIC, make_app, sign_fixtures
from test_distribution import DistributionFixture, REPO

SCRIPTS = REPO / "scripts/release"
COMMIT = "a" * 40


class QuietHandler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass


class ReleaseIntegrationTests(DistributionFixture):
    def setUp(self):
        super().setUp()
        self.download = self.root / "download"
        self.output = self.root / "outputs"
        self.env = {
            "HOME": str(self.root), "PATH": os.environ["PATH"], "GITHUB_OUTPUT": str(self.output),
            "RELEASE_TAG": self.tag, "RELEASE_VERSION": self.version, "GITHUB_EVENT_NAME": "push",
            "EXPECTED_COMMIT": COMMIT, "RELEASE_COMMIT": COMMIT, "INCLUDE_DESKTOP": "true",
            "MANIFEST_DIGEST": assets.sha256_file(self.manifest), "INCLUDE_UPDATER": "false",
            "npm_config_offline": "true", "npm_config_update_notifier": "false",
        }

    def enable_updater(self):
        self.manifest.unlink()
        for target in ("aarch64-apple-darwin", "x86_64-apple-darwin"):
            updater.archive_app(self.assets, self.version, target, make_app(self.root, target, self.version))
        self.env[PUBLIC] = sign_fixtures(self.root, self.assets, self.version)
        with patch.dict(os.environ, self.env, clear=True):
            _, errors = assets.validate(self.assets, self.version, True, True, True)
        self.assertEqual(errors, [])
        self.env.update(INCLUDE_UPDATER="true", MANIFEST_DIGEST=assets.sha256_file(self.manifest))
        self.release["assets"].extend({"name": name, "id": i}
                                      for i, name in enumerate(updater.extra_assets(self.version), 100))

    def distribute(self, mode, **overrides):
        # Stub only distribution's remote commands. The nested validator must
        # actually run Node crypto, even in the forged-manifest tests.
        def run(cmd, **kwargs):
            if cmd[:3] == ["gh", "release", "download"]:
                for i, arg in enumerate(cmd):
                    if arg == "--pattern":
                        shutil.copy(self.assets / cmd[i + 1], self.download)
            elif cmd[:3] == ["gh", "attestation", "verify"]:
                proofs.append(Path(cmd[3]).name)
                self.assertEqual(cmd[4:], ["--repo", updater.REPOSITORY, "--source-ref", f"refs/tags/{self.tag}",
                                           "--source-digest", COMMIT, "--signer-workflow",
                                           f"{updater.REPOSITORY}/.github/workflows/release.yml"])
            else:
                self.assertEqual(cmd, ["scripts/release/verify-release-target.sh"])

        proofs = []
        if self.download.exists():
            shutil.rmtree(self.download)
        self.output.unlink(missing_ok=True)
        with patch.dict(os.environ, {**self.env, **overrides}, clear=True), \
             patch("sys.argv", ["distribution_assets.py", mode]), patch.object(distribution, "ROOT", self.download), \
             patch.object(distribution, "subprocess") as commands:
            commands.check_output.side_effect = [json.dumps(self.release), COMMIT]
            commands.run.side_effect = run
            distribution.main()
        self.assertEqual(proofs, assets.canonical_assets(self.version) if mode == "npm" else [])
        if mode == "npm":
            outputs = dict(line.split("=", 1) for line in self.output.read_text().splitlines())
            self.assertEqual(outputs["commit"], COMMIT)
            self.env["ASSET_IDS"] = outputs["asset_ids"]
        if mode == "recheck":
            self.assertFalse(self.download.exists())

    def check_publication(self):
        # Exercise draft creation, upload selection and the final comparison
        # with a local gh stand-in. Never invoke Git or contact a remote.
        tools = self.root / "scripts/release"
        tools.mkdir(parents=True)
        for name in ("validate_release_assets.py", "check_uploaded_assets.py"):
            (tools / name).symlink_to(SCRIPTS / name)
        target = tools / "verify-release-target.sh"
        target.write_text('#!/bin/sh\necho verify >> events\n')
        target.chmod(0o755)
        notes = self.root / f"docs/releases/{self.tag}.md"
        notes.parent.mkdir(parents=True)
        notes.touch()
        gh = tools / "gh"
        gh.write_text("""#!/bin/sh
set -eu
echo "$2" >> events
case "$1 $2" in
    'release create') test "$4" = --draft ;;
    'release upload') echo "${4##*/}" >> uploads ;;
    'release view') cat view.json ;;
    'release edit') test "$4" = --draft=false ;;
    *) exit 1 ;;
esac
""")
        gh.chmod(0o755)
        expected = [item["name"] for item in self.release["assets"]]
        for names in (expected[:-1], expected + ["updater.pub"], expected):
            (self.root / "events").write_text("")
            (self.root / "uploads").write_text("")
            (self.root / "view.json").write_text(json.dumps({"assets": [{"name": name} for name in names]}))
            result = subprocess.run([SCRIPTS / "publish-release.sh", self.assets], cwd=self.root, capture_output=True,
                                    env=dict(self.env, GH_TOKEN="stub", PATH=f"{tools}:{os.environ['PATH']}"))
            self.assertCountEqual((self.root / "uploads").read_text().splitlines(), expected)
            events = (self.root / "events").read_text().splitlines()
            self.assertEqual(events[:2], ["verify", "create"])
            if names != expected:
                self.assertNotEqual(result.returncode, 0)
                self.assertNotIn("edit", events)
            else:
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(events[-3:], ["view", "verify", "edit"])

    def check_installers(self):
        # Run the post-publish CLI install against the complete manifest. Simulate
        # uname so the same two target archives are selected as on the hosted jobs.
        public = self.root / "public"
        (public / "download").mkdir(parents=True)
        (public / "download" / self.tag).symlink_to(self.assets)
        handler = partial(QuietHandler, directory=str(public))
        uname = self.root / "uname"
        uname.write_text('#!/bin/sh\nif [ "$1" = -s ]; then echo "$OS_NAME"; else echo "$ARCH"; fi\n')
        uname.chmod(0o755)
        with http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
            thread = threading.Thread(target=server.serve_forever)
            thread.start()
            try:
                base = f"http://127.0.0.1:{server.server_port}"
                # The launcher's fallback downloader sees the same manifest.
                download = """
                import { downloadAndCacheBinary } from './packages/cli/lib/launcher.mjs';
                import { PLATFORM_MATRIX } from './packages/cli/lib/platform.mjs';
                for (const {nodePlatform: platform, nodeArch: arch} of Object.values(PLATFORM_MATRIX)) {
                    await downloadAndCacheBinary({platform, arch});
                }
                """
                subprocess.run(["node", "--input-type=module", "-e", download], cwd=REPO, check=True,
                               env=dict(self.env, OPENSUI_INSTALL_BASE_URL=base, OPENSUI_VERSION=self.tag))
                for system, arch, target in (("Linux", "x86_64", "x86_64-unknown-linux-gnu"),
                                             ("Darwin", "arm64", "aarch64-apple-darwin")):
                    env = dict(self.env, OS_NAME=system, ARCH=arch, PATH=f"{self.root}:{os.environ['PATH']}",
                               OPENSUI_INSTALL_BASE_URL=base)
                    prefix = self.root / system
                    subprocess.run(["sh", REPO / "scripts/install.sh", "--version", self.tag, "--mode", "cli",
                                    "--no-service", "--no-modify-path", "--yes", "--prefix", prefix],
                                   check=True, capture_output=True, env=env)
                    output = subprocess.check_output([prefix / "opensui", "--version"], text=True)
                    self.assertEqual(output.strip(), f"opensui-{self.tag}-{target}.tar.gz")
            finally:
                server.shutdown()
                thread.join()
        if shutil.which("pwsh"):
            # Exercise the actual Windows manifest parser and safe ZIP extraction
            # on POSIX without attempting to launch the Windows executable.
            script = """
            . $env:INSTALLER -DetectOnly
            $text = Get-Content -Raw release-assets/SHA256SUMS.txt
            $target = 'x86_64-pc-windows-msvc'
            if ((Resolve-VersionFromSha256Sums $text $target) -ne $env:RELEASE_TAG) { throw 'wrong version' }
            $name = "opensui-$env:RELEASE_TAG-$target.zip"
            $zip = "release-assets/$name"
            if ((Read-Sha256SumsStrict $text $name) -ne (Get-FileHash $zip).Hash) { throw 'wrong digest' }
            Expand-ZipArchiveSafely $zip windows
            """
            env = dict(self.env, INSTALLER=str(REPO / "scripts/install.ps1"), PROCESSOR_ARCHITECTURE="AMD64",
                       POWERSHELL_TELEMETRY_OPTOUT="1", POWERSHELL_UPDATECHECK="Off")
            subprocess.run(["pwsh", "-NoProfile", "-NonInteractive", "-Command", script],
                           cwd=self.root, env=env, capture_output=True, check=True)
            self.assertEqual((self.root / "windows/opensui.exe").read_bytes(), b"MZ test cli")

    def check_consumers(self):
        self.check_publication()
        self.check_installers()
        render_homebrew.render_homebrew_tap(version=self.version, checksums_path=self.manifest, out_dir=self.rendered)
        self.distribute("homebrew", OPENSUI_UPDATER_PUBLIC_KEY="")
        self.assertEqual(list(self.download.iterdir()), [self.download / assets.MANIFEST_NAME])
        plan = update_homebrew.plan_update(self.tag, self.tap, self.rendered, self.download / assets.MANIFEST_NAME)
        self.assertEqual([item["path"] for item in plan], ["Formula/opensui.rb", "Casks/opensui.rb"])
        if shutil.which("ruby"):
            for item in plan:
                subprocess.run(["ruby", "-c", self.rendered / item["path"]], check=True, capture_output=True)

        self.distribute("npm")
        future_switch = "false" if self.env["INCLUDE_UPDATER"] == "true" else "true"
        self.distribute("npm", GITHUB_EVENT_NAME="workflow_dispatch", MANIFEST_DIGEST="",
                        ENABLE_DESKTOP_UPDATER=future_switch, INCLUDE_UPDATER="")
        # Model a stable tagged launcher even when main advances to a prerelease.
        launcher = self.root / "dist/source/packages/cli"
        shutil.copytree(REPO / "packages/cli", launcher, ignore=shutil.ignore_patterns("node_modules"))
        package = launcher / "package.json"
        metadata = json.loads(package.read_text())
        if metadata["version"] != self.version:
            metadata["version"] = self.version
            metadata["optionalDependencies"] = dict.fromkeys(metadata["optionalDependencies"], self.version)
            package.write_text(json.dumps(metadata))
        for cmd in (["node", REPO / "scripts/generate-npm-platform-pkgs.mjs", "--version", self.tag,
                     "--artifacts-dir", self.download, "--out-dir", "dist/npm"],
                    ["node", SCRIPTS / "npm_packages.mjs", "pack"]):
            subprocess.run(cmd, cwd=self.root, env=self.env, check=True, capture_output=True)
        self.assertEqual(len(list((self.root / "dist/packed").glob("*.tgz"))), 6)
        self.release["assets"].reverse()
        self.distribute("recheck", GITHUB_EVENT_NAME="workflow_dispatch")
        first, second = self.release["assets"][:2]
        first["id"], second["id"] = second["id"], first["id"]
        with self.assertRaisesRegex(ValueError, "assets changed"):
            self.distribute("recheck")
        first["id"], second["id"] = second["id"], first["id"]

    def test_ordinary_release_with_updater_enabled_for_future_tags(self):
        self.env[PUBLIC] = TEST_PUBLIC
        self.check_consumers()

    @unittest.skipUnless(updater.CLI.is_file(), "requires pinned Tauri CLI")
    def test_signed_release_and_downgrade_rejection(self):
        ordinary = self.manifest.read_bytes()
        self.enable_updater()
        self.check_consumers()
        extras = updater.extra_assets(self.version)
        self.release["assets"] = [item for item in self.release["assets"] if item["name"] not in extras]
        with self.assertRaisesRegex(ValueError, "assets changed"):
            self.distribute("recheck")
        with self.assertRaisesRegex(ValueError, "assets differ"):
            self.distribute("homebrew")
        self.manifest.write_bytes(ordinary)
        for mode in ("npm", "homebrew"):
            with self.assertRaisesRegex(ValueError, "manifest differs"):
                self.distribute(mode)

    @unittest.skipUnless(updater.CLI.is_file(), "requires pinned Tauri CLI")
    def test_signed_npm_requires_trusted_key_and_rejects_rehashed_forgery(self):
        self.enable_updater()
        manual = {"GITHUB_EVENT_NAME": "workflow_dispatch", "MANIFEST_DIGEST": ""}
        for key in ("", TEST_PUBLIC):
            with self.subTest(key=bool(key)), self.assertRaisesRegex(ValueError, "updater validation failed"):
                self.distribute("npm", **manual, OPENSUI_UPDATER_PUBLIC_KEY=key)
            self.assertFalse(self.output.exists())
        feed = self.assets / updater.FEED
        installer = self.assets / updater.packages(self.version)["windows-x86_64"]
        signature = self.assets / (installer.name + ".sig")
        other = self.assets / (updater.packages(self.version)["linux-x86_64-deb"] + ".sig")
        entries, _ = assets.read_manifest(self.manifest)
        for path, bad in ((feed, feed.read_bytes().replace(b"https:", b"http:")),
                          (signature, other.read_bytes()),
                          (installer, installer.read_bytes() + b"changed")):
            with self.subTest(file=path.name):
                original = path.read_bytes()
                path.write_bytes(bad)
                if path != feed:
                    feed.write_bytes(updater.feed_bytes(self.assets, self.version))
                self.manifest.write_text("".join(
                    f"{assets.sha256_file(self.assets / name)}  {name}\n" for name in entries
                ))
                with self.assertRaisesRegex(ValueError, "updater validation failed"):
                    self.distribute("npm", **manual)
                self.assertFalse(self.output.exists())
                path.write_bytes(original)
