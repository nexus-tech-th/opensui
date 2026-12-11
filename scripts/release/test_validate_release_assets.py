#!/usr/bin/env python3
"""Unit tests for validate_release_assets.py."""

from __future__ import annotations

import hashlib
import io
import pathlib
import tarfile
import tempfile
import unittest
import zipfile

import validate_release_assets as validate


VERSION = "0.2.0"


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def dmg_bytes() -> bytes:
    data = bytearray(b"dmg-data" + bytes(1024))
    data[-512:-508] = b"koly"
    data[-508:-504] = (4).to_bytes(4, "big")
    data[-504:-500] = (512).to_bytes(4, "big")
    return bytes(data)


class ValidateReleaseAssetsTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tempdir = tempfile.TemporaryDirectory()
        self.addCleanup(self.tempdir.cleanup)
        self.root = pathlib.Path(self.tempdir.name)

    def write_cli_assets(self) -> None:
        for target in validate.CLI_TARGETS:
            if target.endswith("windows-msvc"):
                path = self.root / f"opensui-v{VERSION}-{target}.zip"
                with zipfile.ZipFile(path, "w") as archive:
                    archive.writestr("opensui.exe", b"MZ fake cli")
            else:
                path = self.root / f"opensui-v{VERSION}-{target}.tar.gz"
                payload = b"#!/bin/sh\necho opensui\n"
                with tarfile.open(path, "w:gz") as archive:
                    info = tarfile.TarInfo("opensui")
                    info.size = len(payload)
                    info.mode = 0o755
                    archive.addfile(info, io.BytesIO(payload))

    def desktop_payloads(self) -> dict[str, bytes]:
        return {
            f"opensui-desktop-v{VERSION}-aarch64-apple-darwin.dmg": dmg_bytes(),
            f"opensui-desktop-v{VERSION}-x86_64-apple-darwin.dmg": dmg_bytes(),
            f"opensui-desktop-v{VERSION}-x86_64-pc-windows-msvc-setup.exe": b"MZ fake nsis installer",
            f"opensui-desktop-v{VERSION}-x86_64-unknown-linux-gnu.deb": b"!<arch>\nfake deb",
            f"opensui-desktop-v{VERSION}-x86_64-unknown-linux-gnu.AppImage": b"\x7fELF fake appimage",
        }

    def write_desktop_assets(self) -> None:
        for name, payload in self.desktop_payloads().items():
            (self.root / name).write_bytes(payload)

    def write_all_assets(self) -> None:
        self.write_cli_assets()
        self.write_desktop_assets()

    def validate(self, include_desktop: bool, write_manifest: bool = True):
        return validate.validate(self.root, VERSION, include_desktop, write_manifest)

    def test_cli_only_validation_writes_exact_manifest_in_canonical_order(self) -> None:
        self.write_cli_assets()
        expected_names, errors = self.validate(include_desktop=False)
        self.assertEqual(errors, [])
        self.assertEqual(len(expected_names), 5)

        lines = (self.root / validate.MANIFEST_NAME).read_text(encoding="utf-8").splitlines()
        self.assertEqual(len(lines), 5)
        self.assertEqual(
            lines,
            [
                f"{sha256_bytes((self.root / name).read_bytes())}  {name}"
                for name in expected_names
            ],
        )

    def test_cli_and_desktop_validation_writes_exact_manifest_in_canonical_order(self) -> None:
        self.write_all_assets()
        expected_names, errors = self.validate(include_desktop=True)
        self.assertEqual(errors, [])
        self.assertEqual(len(expected_names), 10)
        self.assertEqual(
            expected_names[-5:],
            [
                f"opensui-desktop-v{VERSION}-aarch64-apple-darwin.dmg",
                f"opensui-desktop-v{VERSION}-x86_64-apple-darwin.dmg",
                f"opensui-desktop-v{VERSION}-x86_64-pc-windows-msvc-setup.exe",
                f"opensui-desktop-v{VERSION}-x86_64-unknown-linux-gnu.deb",
                f"opensui-desktop-v{VERSION}-x86_64-unknown-linux-gnu.AppImage",
            ],
        )
        lines = (self.root / validate.MANIFEST_NAME).read_text(encoding="utf-8").splitlines()
        self.assertEqual(len(lines), 10)
        self.assertEqual(
            lines,
            [
                f"{sha256_bytes((self.root / name).read_bytes())}  {name}"
                for name in expected_names
            ],
        )

    def test_existing_exact_manifest_is_accepted(self) -> None:
        self.write_all_assets()
        _, errors = self.validate(include_desktop=True)
        self.assertEqual(errors, [])
        _, errors = self.validate(include_desktop=True)
        self.assertEqual(errors, [])

    def test_missing_desktop_files_are_reported(self) -> None:
        self.write_cli_assets()
        _, errors = self.validate(include_desktop=True)
        missing = [error for error in errors if error.startswith("missing release asset: opensui-desktop-")]
        self.assertEqual(len(missing), 5)

    def test_unexpected_extra_file_is_rejected(self) -> None:
        self.write_cli_assets()
        (self.root / "unexpected.txt").write_text("extra", encoding="utf-8")
        _, errors = self.validate(include_desktop=False)
        self.assertTrue(any("unexpected files" in error for error in errors))

    def test_desktop_file_is_unexpected_in_cli_only_mode(self) -> None:
        self.write_cli_assets()
        name = f"opensui-desktop-v{VERSION}-x86_64-unknown-linux-gnu.deb"
        (self.root / name).write_bytes(b"!<arch>\n")
        _, errors = self.validate(include_desktop=False)
        self.assertTrue(any(name in error and "unexpected files" in error for error in errors))

    def test_bad_desktop_magic_headers_are_rejected(self) -> None:
        bad_payloads = {
            f"opensui-desktop-v{VERSION}-x86_64-pc-windows-msvc-setup.exe": b"PX not a PE",
            f"opensui-desktop-v{VERSION}-x86_64-unknown-linux-gnu.deb": b"not-ar!\n",
            f"opensui-desktop-v{VERSION}-x86_64-unknown-linux-gnu.AppImage": b"NOPE fake appimage",
        }
        for name, payload in bad_payloads.items():
            with self.subTest(name=name):
                for child in self.root.iterdir():
                    child.unlink()
                self.write_all_assets()
                (self.root / name).write_bytes(payload)
                _, errors = self.validate(include_desktop=True)
                self.assertTrue(any(name in error for error in errors), errors)

    def test_dmg_without_udif_koly_trailer_is_rejected(self) -> None:
        self.write_all_assets()
        name = f"opensui-desktop-v{VERSION}-aarch64-apple-darwin.dmg"
        (self.root / name).write_bytes(b"not a udif image" + bytes(1024))
        _, errors = self.validate(include_desktop=True)
        self.assertTrue(any("UDIF 'koly' trailer" in error for error in errors), errors)

    def test_empty_desktop_file_is_rejected(self) -> None:
        self.write_all_assets()
        name = f"opensui-desktop-v{VERSION}-x86_64-unknown-linux-gnu.deb"
        (self.root / name).write_bytes(b"")
        _, errors = self.validate(include_desktop=True)
        self.assertTrue(any(f"{name} is empty" in error for error in errors), errors)

    def test_mismatched_manifest_is_rejected(self) -> None:
        self.write_cli_assets()
        _, errors = self.validate(include_desktop=False)
        self.assertEqual(errors, [])
        manifest = self.root / validate.MANIFEST_NAME
        lines = manifest.read_text(encoding="utf-8").splitlines()
        manifest.write_text(lines[0] + "\n", encoding="utf-8")
        _, errors = self.validate(include_desktop=False)
        self.assertTrue(any("SHA256SUMS.txt is not exact" in error for error in errors), errors)

    def test_invalid_version_is_rejected(self) -> None:
        _, errors = validate.validate(self.root, "0.2.0/../bad", False, True)
        self.assertEqual(errors, ["invalid bare semver version: '0.2.0/../bad'"])

    def test_build_metadata_version_is_rejected_for_oci_compatibility(self) -> None:
        _, errors = validate.validate(self.root, "1.2.3+build.1", False, True)
        self.assertEqual(errors, ["invalid bare semver version: '1.2.3+build.1'"])


if __name__ == "__main__":
    unittest.main()
