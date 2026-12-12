"""Release tests use temporary packages and disposable keys. No network."""
from __future__ import annotations

import base64
import json
import os
import pathlib
import plistlib
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import desktop_updater as updater
import test_validate_release_assets as base
import validate_release_assets as release

VERSION = base.VERSION
PUBLIC = "OPENSUI_UPDATER_PUBLIC_KEY"
PRIVATE = "TAURI_SIGNING_PRIVATE_KEY"
PASSWORD = "TAURI_SIGNING_PRIVATE_KEY_PASSWORD"
TEST_PUBLIC = base64.b64encode(
    b"untrusted comment: minisign public key: 05021D5D055DD1C6\n"
    b"RWTG0V0FXR0CBX1IrtwEZ7JRBE6ECfkLd6BsrLXclKvWR/iGu43y2HKU\n"
).decode()


def make_app(work, target, version):
    bundle = work / target
    contents = bundle / "macos/OpenSUI.app/Contents"
    macos = contents / "MacOS"
    macos.mkdir(parents=True)
    (contents / "Info.plist").write_bytes(plistlib.dumps({
        "CFBundleIdentifier": "dev.opensui.desktop", "CFBundleExecutable": "opensui-desktop",
        "CFBundleShortVersionString": version,
    }))
    for name in ("opensui", "opensui-desktop"):
        exe = macos / name
        cpu = b"\x0c" if target.startswith("aarch64") else b"\x07"
        exe.write_bytes(b"\xcf\xfa\xed\xfe" + cpu + b"\x00\x00\x01" + name.encode())
        exe.chmod(0o755)
    return bundle


def sign_fixtures(work, assets, version):
    disposable = work / "disposable.key"
    password = "temporary-test-only"
    env = {"PATH": os.environ["PATH"], "CI": "true"}
    subprocess.run(
        ["node", str(updater.CLI), "signer", "generate", "--ci", "-p", password, "-w", str(disposable)],
        env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True,
    )
    key = (work / "disposable.key.pub").read_text().strip()
    env.update({PUBLIC: key, PRIVATE: disposable.read_text().strip(), PASSWORD: password})
    with patch.dict(os.environ, env, clear=True):
        updater.sign(assets, version)
    return key


class DesktopUpdaterTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.work = pathlib.Path(temp.name)
        self.assets = self.work / "assets"
        self.assets.mkdir()
        self.output = self.work / "outputs"
        self.output.touch()
        environment = patch.dict(os.environ, {
            "PATH": os.environ["PATH"], "CI": "true", "GITHUB_OUTPUT": str(self.output),
            "GITHUB_REPOSITORY": updater.REPOSITORY, "RELEASE_VERSION": VERSION,
        }, clear=True)
        environment.start()
        self.addCleanup(environment.stop)

    def test_disabled_by_default_and_bad_opt_in_rejected_before_build(self):
        updater.configure()
        self.assertEqual(self.output.read_bytes(), b"")
        os.environ["ENABLE_DESKTOP_UPDATER"] = "false"
        os.environ[PUBLIC] = TEST_PUBLIC
        updater.configure()
        self.assertEqual(self.output.read_bytes(), b"")
        os.environ["ENABLE_DESKTOP_UPDATER"] = "yes"
        with self.assertRaises(ValueError):
            updater.configure()
        os.environ["ENABLE_DESKTOP_UPDATER"] = "true"
        for key in ("", "invalid", TEST_PUBLIC + "\ninjected=1", base64.b64encode(b"test").decode()):
            os.environ[PUBLIC] = key
            with self.assertRaises(ValueError):
                updater.configure()
        os.environ[PUBLIC] = TEST_PUBLIC
        updater.configure()
        self.assertEqual(self.output.read_text(), f"enabled=true\npublic_key={TEST_PUBLIC}\n")
        os.environ["GITHUB_REPOSITORY"] = "fork/other"
        with self.assertRaises(ValueError):
            updater.configure()

    def test_mac_archive_must_contain_both_correct_executables_and_matching_app(self):
        for scenario in ("link", "missing", "arch", "version", "mode"):
            with self.subTest(scenario=scenario):
                bundle = make_app(self.work, scenario, VERSION)
                contents = bundle / "macos/OpenSUI.app/Contents"
                sidecar = contents / "MacOS/opensui"
                if scenario == "link":
                    (contents / "link").symlink_to("../outside")
                elif scenario == "missing":
                    sidecar.unlink()
                elif scenario == "mode":
                    sidecar.chmod(0o644)
                elif scenario == "version":
                    (contents / "Info.plist").write_bytes(plistlib.dumps({"CFBundleShortVersionString": "9.9.9"}))
                target = "aarch64-apple-darwin" if scenario == "arch" else "x86_64-apple-darwin"
                with self.assertRaises(ValueError):
                    updater.archive_app(self.assets, VERSION, target, bundle)
                for child in self.assets.iterdir():
                    child.unlink()

    def prepare(self):
        fixture = base.ValidateReleaseAssetsTests()
        fixture.root = self.assets
        fixture.write_all_assets()
        for target in ("aarch64-apple-darwin", "x86_64-apple-darwin"):
            updater.archive_app(self.assets, VERSION, target, make_app(self.work, target, VERSION))

    def test_no_unsigned_fallback_or_unexpected_release_assets(self):
        self.prepare()
        self.assertTrue(release.validate(self.assets, VERSION, True, True)[1])
        self.assertTrue(release.validate(self.assets, VERSION, False, True, True)[1])
        self.assertTrue(release.validate(self.assets, VERSION, True, True, True)[1])
        self.assertFalse((self.assets / release.MANIFEST_NAME).exists())
        with self.assertRaises(ValueError):
            updater.sign(self.assets, VERSION)
        self.assertFalse((self.assets / updater.FEED).exists())

    def test_signer_errors_never_print_key_or_password(self):
        self.prepare()
        os.environ.update({PUBLIC: TEST_PUBLIC, PRIVATE: "private-canary", PASSWORD: "password-canary"})
        proc = subprocess.run(
            [os.sys.executable, updater.__file__, "sign", "--assets-dir", str(self.assets)],
            capture_output=True, text=True, check=False,
        )
        self.assertNotEqual(proc.returncode, 0)
        self.assertNotIn("canary", proc.stdout + proc.stderr)
        self.assertFalse((self.assets / updater.FEED).exists())

    @unittest.skipUnless(updater.CLI.exists(), "install apps/desktop dependencies to run the Tauri CLI proof")
    def test_real_tauri_signatures_exact_feed_checksums_and_tamper_rejection(self):
        self.prepare()
        os.environ[PUBLIC] = sign_fixtures(self.work, self.assets, VERSION)
        names, errors = release.validate(self.assets, VERSION, True, True, True)
        self.assertEqual(errors, [])
        self.assertEqual(len(names), 18)
        manifest = self.assets / release.MANIFEST_NAME
        digests, errors = release.read_manifest(manifest)
        self.assertEqual(errors, [])
        self.assertEqual(list(digests), names)
        upload_list = self.work / "publish.txt"
        subprocess.run(
            [os.sys.executable, release.__file__, "--assets-dir", str(self.assets), "--version", VERSION,
             "--include-desktop", "--include-updater", "--write-asset-list", str(upload_list)],
            check=True, capture_output=True,
        )
        self.assertEqual(upload_list.read_text().splitlines(), names + [release.MANIFEST_NAME])
        subprocess.run(
            [os.sys.executable, str(pathlib.Path(release.__file__).with_name("render_homebrew.py")),
             "--version", VERSION, "--checksums", str(manifest), "--include-cask",
             "--out-dir", str(self.work / "homebrew")],
            check=True, capture_output=True,
        )
        self.assertTrue((self.work / "homebrew/Casks/opensui.rb").is_file())
        self.assertEqual(release.validate(self.assets, VERSION, True, False, True)[1], [])
        self.assertTrue(release.validate(self.assets, VERSION, True, False)[1])
        feed = self.assets / updater.FEED
        original = feed.read_bytes()
        data = json.loads(original)
        self.assertEqual(data["version"], VERSION)
        self.assertEqual(set(data["platforms"]), {
            "darwin-aarch64", "darwin-x86_64", "linux-x86_64-appimage", "linux-x86_64-deb", "windows-x86_64",
        })
        for platform, name in updater.packages(VERSION).items():
            item = data["platforms"][platform]
            self.assertEqual(item["signature"], (self.assets / (name + ".sig")).read_text().strip())
            self.assertEqual(item["url"], f"https://github.com/nexus-tech-th/opensui/releases/download/v{VERSION}/{name}")
        manifest.unlink()
        for bad in [original.replace(b"https:", b"http:"), original.replace(VERSION.encode(), b"9.9.9")]:
            feed.write_bytes(bad)
            self.assertTrue(release.validate(self.assets, VERSION, True, True, True)[1])
            self.assertFalse(manifest.exists())
        feed.write_bytes(original)
        with patch.dict(os.environ, {PUBLIC: TEST_PUBLIC}):
            self.assertTrue(release.validate(self.assets, VERSION, True, True, True)[1])
        linux = self.assets / updater.packages(VERSION)["linux-x86_64-appimage"]
        signature = self.assets / (linux.name + ".sig")
        signed = signature.read_bytes()
        altered = base64.b64decode(signed).replace(b"timestamp:", b"timestamp:1")
        signature.write_bytes(base64.b64encode(altered))
        feed.write_bytes(updater.feed_bytes(self.assets, VERSION))
        self.assertTrue(release.validate(self.assets, VERSION, True, True, True)[1])
        self.assertFalse(manifest.exists())
        signature.write_bytes(signed)
        feed.write_bytes(original)
        with linux.open("ab") as handle:
            handle.write(b"tampered")
        self.assertTrue(release.validate(self.assets, VERSION, True, True, True)[1])
        self.assertFalse(manifest.exists())
        signature.unlink()
        self.assertTrue(release.validate(self.assets, VERSION, True, True, True)[1])


if __name__ == "__main__":
    unittest.main()
