#!/usr/bin/env python3
"""Unit tests for render_homebrew.py and Homebrew templates."""

from __future__ import annotations

import hashlib
import pathlib
import shutil
import subprocess
import sys
import tempfile
import unittest

import render_homebrew as rh

REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]
RENDER_SCRIPT = pathlib.Path(__file__).resolve().parent / "render_homebrew.py"
RUBY = shutil.which("ruby")

VERSION = "0.2.1"

CLI_ASSETS = [
    f"opensui-v{VERSION}-x86_64-unknown-linux-gnu.tar.gz",
    f"opensui-v{VERSION}-aarch64-unknown-linux-gnu.tar.gz",
    f"opensui-v{VERSION}-aarch64-apple-darwin.tar.gz",
    f"opensui-v{VERSION}-x86_64-apple-darwin.tar.gz",
    f"opensui-v{VERSION}-x86_64-pc-windows-msvc.zip",
]

DESKTOP_ASSETS = [
    f"opensui-desktop-v{VERSION}-aarch64-apple-darwin.dmg",
    f"opensui-desktop-v{VERSION}-x86_64-apple-darwin.dmg",
    f"opensui-desktop-v{VERSION}-x86_64-pc-windows-msvc-setup.exe",
    f"opensui-desktop-v{VERSION}-x86_64-unknown-linux-gnu.deb",
    f"opensui-desktop-v{VERSION}-x86_64-unknown-linux-gnu.AppImage",
]


def fake_digest(label: str) -> str:
    return hashlib.sha256(label.encode("utf-8")).hexdigest()


def build_manifest(asset_names: list[str], overrides: dict[str, str] | None = None) -> str:
    overrides = overrides or {}
    lines = [f"{overrides.get(name, fake_digest(name))}  {name}" for name in asset_names]
    return "\n".join(lines) + "\n"


class RenderHomebrewTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tempdir = tempfile.TemporaryDirectory()
        self.addCleanup(self.tempdir.cleanup)
        self.root = pathlib.Path(self.tempdir.name)
        self.checksums = self.root / "SHA256SUMS.txt"
        self.out_dir = self.root / "tap"

    def assert_ruby_syntax(self, path: pathlib.Path) -> None:
        if not RUBY:
            return
        result = subprocess.run([RUBY, "-c", str(path)], capture_output=True, text=True, check=False)
        self.assertEqual(
            result.returncode,
            0,
            f"ruby -c failed for {path}:\nstdout={result.stdout}\nstderr={result.stderr}",
        )

    def test_renders_formula_and_cask_with_exact_real_checksums(self) -> None:
        all_assets = CLI_ASSETS + DESKTOP_ASSETS
        self.checksums.write_text(build_manifest(all_assets), encoding="utf-8")

        written = rh.render_homebrew_tap(
            version=VERSION,
            checksums_path=self.checksums,
            out_dir=self.out_dir,
        )

        formula_path = self.out_dir / "Formula" / "opensui.rb"
        cask_path = self.out_dir / "Casks" / "opensui.rb"
        self.assertEqual(written, [formula_path, cask_path])
        self.assertTrue(formula_path.is_file())
        self.assertTrue(cask_path.is_file())

        formula = formula_path.read_text(encoding="utf-8")
        self.assertNotIn(rh.ZERO_SHA256, formula)
        self.assertNotIn("placeholder", formula.lower())
        self.assertIn('class Opensui < Formula', formula)
        self.assertIn('homepage "https://github.com/nexus-tech-th/opensui"', formula)
        self.assertIn(f'version "{VERSION}"', formula)
        self.assertIn('depends_on "git"', formula)
        self.assertIn('bin.install "opensui"', formula)
        self.assertIn('run [opt_bin/"opensui", "serve", "--bind", "127.0.0.1:4310"]', formula)
        self.assertIn('assert_match version.to_s, shell_output("#{bin}/opensui --version")', formula)
        for _, _, target in rh.FORMULA_TARGETS:
            asset = f"opensui-v{VERSION}-{target}.tar.gz"
            self.assertIn(f'sha256 "{fake_digest(asset)}"', formula)
            self.assertIn(f"opensui-v#{{version}}-{target}.tar.gz", formula)

        cask = cask_path.read_text(encoding="utf-8")
        self.assertNotIn(rh.ZERO_SHA256, cask)
        self.assertNotIn("placeholder", cask.lower())
        self.assertIn('cask "opensui" do', cask)
        self.assertIn('arch arm: "aarch64", intel: "x86_64"', cask)
        self.assertIn(f'version "{VERSION}"', cask)
        self.assertIn(
            f'sha256 arm:   "{fake_digest(f"opensui-desktop-v{VERSION}-aarch64-apple-darwin.dmg")}"',
            cask,
        )
        self.assertIn(
            f'intel: "{fake_digest(f"opensui-desktop-v{VERSION}-x86_64-apple-darwin.dmg")}"',
            cask,
        )
        self.assertIn(
            'url "https://github.com/nexus-tech-th/opensui/releases/download/v#{version}/opensui-desktop-v#{version}-#{arch}-apple-darwin.dmg"',
            cask,
        )
        self.assertIn('app "OpenSUI.app"', cask)
        self.assertIn('"~/Library/Application Support/dev.opensui.desktop"', cask)
        self.assertIn('"~/Library/Caches/dev.opensui.desktop"', cask)
        self.assertIn("unsigned alpha", cask.lower())
        self.assertIn("bundles the opensui sidecar", cask.lower())
        self.assertIn("optional separately managed persistent cli daemon", cask.lower())
        self.assertIn("brew install nexus-tech-th/tap/opensui", cask)

        self.assert_ruby_syntax(formula_path)
        self.assert_ruby_syntax(cask_path)

    def test_cli_only_manifest_skips_cask_by_default_and_no_include_cask_flag(self) -> None:
        self.checksums.write_text(build_manifest(CLI_ASSETS), encoding="utf-8")
        written = rh.render_homebrew_tap(
            version=VERSION,
            checksums_path=self.checksums,
            out_dir=self.out_dir,
        )
        self.assertEqual(written, [self.out_dir / "Formula" / "opensui.rb"])
        self.assertFalse((self.out_dir / "Casks" / "opensui.rb").exists())

        full_out = self.root / "tap-no-cask"
        self.checksums.write_text(build_manifest(CLI_ASSETS + DESKTOP_ASSETS), encoding="utf-8")
        written_no_cask = rh.render_homebrew_tap(
            version=VERSION,
            checksums_path=self.checksums,
            out_dir=full_out,
            include_cask=False,
        )
        self.assertEqual(written_no_cask, [full_out / "Formula" / "opensui.rb"])
        self.assertFalse((full_out / "Casks" / "opensui.rb").exists())

    def test_include_cask_fails_closed_when_desktop_dmgs_missing(self) -> None:
        self.checksums.write_text(build_manifest(CLI_ASSETS), encoding="utf-8")
        with self.assertRaisesRegex(rh.HomebrewRenderError, "--include-cask requires macOS desktop DMGs"):
            rh.render_homebrew_tap(
                version=VERSION,
                checksums_path=self.checksums,
                out_dir=self.out_dir,
                include_cask=True,
            )
        self.assertFalse(self.out_dir.exists())

    def test_partial_desktop_dmgs_fail_closed(self) -> None:
        for present, missing in (
            (f"opensui-desktop-v{VERSION}-aarch64-apple-darwin.dmg", f"opensui-desktop-v{VERSION}-x86_64-apple-darwin.dmg"),
            (f"opensui-desktop-v{VERSION}-x86_64-apple-darwin.dmg", f"opensui-desktop-v{VERSION}-aarch64-apple-darwin.dmg"),
        ):
            with self.subTest(present=present):
                self.checksums.write_text(build_manifest(CLI_ASSETS + [present]), encoding="utf-8")
                with self.assertRaisesRegex(rh.HomebrewRenderError, f"incomplete macOS desktop DMGs.*{missing}"):
                    rh.render_homebrew_tap(
                        version=VERSION,
                        checksums_path=self.checksums,
                        out_dir=self.out_dir,
                    )
                self.assertFalse(self.out_dir.exists())

    def test_missing_required_cli_archive_fails_closed(self) -> None:
        for _, _, target in rh.FORMULA_TARGETS:
            missing = f"opensui-v{VERSION}-{target}.tar.gz"
            with self.subTest(missing=missing):
                remaining = [name for name in CLI_ASSETS if name != missing]
                self.checksums.write_text(build_manifest(remaining), encoding="utf-8")
                with self.assertRaisesRegex(rh.HomebrewRenderError, f"missing required checksum entry for {missing}"):
                    rh.render_homebrew_tap(
                        version=VERSION,
                        checksums_path=self.checksums,
                        out_dir=self.out_dir,
                    )
                self.assertFalse(self.out_dir.exists())

    def test_rejects_zero_filled_placeholder_sha256(self) -> None:
        for bad_target in (
            f"opensui-v{VERSION}-aarch64-apple-darwin.tar.gz",
            f"opensui-desktop-v{VERSION}-x86_64-apple-darwin.dmg",
        ):
            with self.subTest(bad_target=bad_target):
                self.checksums.write_text(
                    build_manifest(CLI_ASSETS + DESKTOP_ASSETS, overrides={bad_target: rh.ZERO_SHA256}),
                    encoding="utf-8",
                )
                with self.assertRaisesRegex(rh.HomebrewRenderError, f"zero-filled placeholder SHA-256 is forbidden for {bad_target}"):
                    rh.render_homebrew_tap(
                        version=VERSION,
                        checksums_path=self.checksums,
                        out_dir=self.out_dir,
                    )
                self.assertFalse(self.out_dir.exists())

    def test_rejects_malformed_empty_missing_and_duplicate_manifests(self) -> None:
        with self.assertRaisesRegex(rh.HomebrewRenderError, "does not exist"):
            rh.render_homebrew_tap(
                version=VERSION,
                checksums_path=self.root / "missing.txt",
                out_dir=self.out_dir,
            )

        self.checksums.write_text("", encoding="utf-8")
        with self.assertRaisesRegex(rh.HomebrewRenderError, "is empty"):
            rh.render_homebrew_tap(version=VERSION, checksums_path=self.checksums, out_dir=self.out_dir)

        sample_asset = CLI_ASSETS[0]
        good_digest = fake_digest(sample_asset)
        bad_manifests = [
            (f"{good_digest.upper()}  {sample_asset}\n", "not '<64 lowercase hex>  <filename>'"),
            (f"{good_digest} {sample_asset}\n", "not '<64 lowercase hex>  <filename>'"),
            (f"{'a' * 63}  {sample_asset}\n", "not '<64 lowercase hex>  <filename>'"),
            (f"{'g' * 64}  {sample_asset}\n", "not '<64 lowercase hex>  <filename>'"),
            (f"{good_digest}  {sample_asset}\n\n", "not '<64 lowercase hex>  <filename>'"),
            (f"{good_digest}  {sample_asset}\n{fake_digest('other')}  {sample_asset}\n", f"duplicate entries for {sample_asset}"),
        ]
        for content, expected_pattern in bad_manifests:
            with self.subTest(expected_pattern=expected_pattern):
                self.checksums.write_text(content, encoding="utf-8")
                with self.assertRaisesRegex(rh.HomebrewRenderError, expected_pattern):
                    rh.render_homebrew_tap(version=VERSION, checksums_path=self.checksums, out_dir=self.out_dir)

    def test_rejects_invalid_version_and_repo_and_supports_custom_repo(self) -> None:
        self.checksums.write_text(build_manifest(CLI_ASSETS + DESKTOP_ASSETS), encoding="utf-8")
        for bad_version in ("v0.2.1", "", "0.2.1/../bad", '0.2.1"'):
            with self.subTest(bad_version=bad_version):
                with self.assertRaisesRegex(rh.HomebrewRenderError, "invalid bare semver version"):
                    rh.render_homebrew_tap(version=bad_version, checksums_path=self.checksums, out_dir=self.out_dir)

        for bad_repo in ("nexus-tech-th", "a/b/c", "../opensui", 'nexus/open"sui'):
            with self.subTest(bad_repo=bad_repo):
                with self.assertRaisesRegex(rh.HomebrewRenderError, "invalid GitHub repository slug"):
                    rh.render_homebrew_tap(
                        version=VERSION,
                        checksums_path=self.checksums,
                        out_dir=self.out_dir,
                        repo=bad_repo,
                    )

        rh.render_homebrew_tap(
            version=VERSION,
            checksums_path=self.checksums,
            out_dir=self.out_dir,
            repo="example-org/opensui-fork",
        )
        formula = (self.out_dir / "Formula" / "opensui.rb").read_text(encoding="utf-8")
        cask = (self.out_dir / "Casks" / "opensui.rb").read_text(encoding="utf-8")
        self.assertIn('homepage "https://github.com/example-org/opensui-fork"', formula)
        self.assertIn("https://github.com/example-org/opensui-fork/releases/download/", formula)
        self.assertIn('homepage "https://github.com/example-org/opensui-fork"', cask)
        self.assertIn("brew install example-org/tap/opensui", cask)
        self.assert_ruby_syntax(self.out_dir / "Formula" / "opensui.rb")
        self.assert_ruby_syntax(self.out_dir / "Casks" / "opensui.rb")

    def test_idempotent_deterministic_output(self) -> None:
        all_assets = CLI_ASSETS + DESKTOP_ASSETS
        self.checksums.write_text(build_manifest(all_assets), encoding="utf-8")
        rh.render_homebrew_tap(version=VERSION, checksums_path=self.checksums, out_dir=self.out_dir)
        first_formula = (self.out_dir / "Formula" / "opensui.rb").read_bytes()
        first_cask = (self.out_dir / "Casks" / "opensui.rb").read_bytes()

        # Re-running with reversed SHA256SUMS.txt line order must yield byte-identical output.
        self.checksums.write_text(build_manifest(list(reversed(all_assets))), encoding="utf-8")
        rh.render_homebrew_tap(version=VERSION, checksums_path=self.checksums, out_dir=self.out_dir)
        second_formula = (self.out_dir / "Formula" / "opensui.rb").read_bytes()
        second_cask = (self.out_dir / "Casks" / "opensui.rb").read_bytes()

        self.assertEqual(first_formula, second_formula)
        self.assertEqual(first_cask, second_cask)

    def test_cli_subprocess_and_repo_templates_syntax(self) -> None:
        self.checksums.write_text(build_manifest(CLI_ASSETS + DESKTOP_ASSETS), encoding="utf-8")
        ok = subprocess.run(
            [
                sys.executable,
                str(RENDER_SCRIPT),
                "--version",
                VERSION,
                "--checksums",
                str(self.checksums),
                "--out-dir",
                str(self.out_dir),
                "--repo",
                "nexus-tech-th/opensui",
                "--include-cask",
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(ok.returncode, 0, ok.stderr)
        self.assertIn("Formula/opensui.rb", ok.stdout)
        self.assertIn("Casks/opensui.rb", ok.stdout)
        self.assert_ruby_syntax(self.out_dir / "Formula" / "opensui.rb")
        self.assert_ruby_syntax(self.out_dir / "Casks" / "opensui.rb")

        self.checksums.write_text(build_manifest(CLI_ASSETS), encoding="utf-8")
        fail = subprocess.run(
            [
                sys.executable,
                str(RENDER_SCRIPT),
                "--version",
                VERSION,
                "--checksums",
                str(self.checksums),
                "--out-dir",
                str(self.root / "fail-out"),
                "--include-cask",
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(fail.returncode, 1)
        self.assertIn("render-homebrew: error:", fail.stderr)

        formula_template = REPO_ROOT / "packaging" / "homebrew" / "opensui.rb"
        cask_template = REPO_ROOT / "packaging" / "homebrew" / "Casks" / "opensui.rb"
        self.assertTrue(formula_template.is_file())
        self.assertTrue(cask_template.is_file())
        self.assert_ruby_syntax(formula_template)
        self.assert_ruby_syntax(cask_template)
        cask_template_text = cask_template.read_text(encoding="utf-8")
        self.assertIn("~/Library/WebKit/dev.opensui.desktop", cask_template_text)
        self.assertIn("~/Library/HTTPStorages/dev.opensui.desktop", cask_template_text)
        self.assertIn("~/Library/Preferences/dev.opensui.desktop.plist", cask_template_text)
        self.assertIn(
            "~/Library/Saved Application State/dev.opensui.desktop.savedState",
            cask_template_text,
        )

    def test_reusing_out_dir_removes_stale_cask_and_preflights_invalid_target(self) -> None:
        self.checksums.write_text(build_manifest(CLI_ASSETS + DESKTOP_ASSETS), encoding="utf-8")
        rh.render_homebrew_tap(
            version=VERSION,
            checksums_path=self.checksums,
            out_dir=self.out_dir,
        )
        cask_path = self.out_dir / "Casks" / "opensui.rb"
        formula_path = self.out_dir / "Formula" / "opensui.rb"
        self.assertTrue(cask_path.is_file())
        self.assertIn("~/Library/WebKit/dev.opensui.desktop", cask_path.read_text(encoding="utf-8"))

        # Re-rendering CLI-only into the same out-dir must remove the stale Cask.
        self.checksums.write_text(build_manifest(CLI_ASSETS), encoding="utf-8")
        written = rh.render_homebrew_tap(
            version=VERSION,
            checksums_path=self.checksums,
            out_dir=self.out_dir,
        )
        self.assertEqual(written, [formula_path])
        self.assertFalse(cask_path.exists())

        # If out-dir/Casks is a blocking regular file, rendering with desktop DMGs
        # must fail before mutating Formula/opensui.rb.
        sentinel = "# sentinel formula\n"
        formula_path.write_text(sentinel, encoding="utf-8")
        (self.out_dir / "Casks").rmdir()
        (self.out_dir / "Casks").write_text("not a directory", encoding="utf-8")
        self.checksums.write_text(build_manifest(CLI_ASSETS + DESKTOP_ASSETS), encoding="utf-8")
        with self.assertRaises(rh.HomebrewRenderError):
            rh.render_homebrew_tap(
                version=VERSION,
                checksums_path=self.checksums,
                out_dir=self.out_dir,
            )
        self.assertEqual(formula_path.read_text(encoding="utf-8"), sentinel)

    def test_rejects_traversal_and_hidden_manifest_filenames(self) -> None:
        for bad_name in ("../../evil", "dir/file.tar.gz", "dir\\file.tar.gz", ".hidden"):
            manifest = build_manifest(CLI_ASSETS) + f"{'a' * 64}  {bad_name}\n"
            self.checksums.write_text(manifest, encoding="utf-8")
            with self.assertRaises(rh.HomebrewRenderError):
                rh.render_homebrew_tap(
                    version=VERSION,
                    checksums_path=self.checksums,
                    out_dir=self.out_dir,
                )


if __name__ == "__main__":
    unittest.main()
