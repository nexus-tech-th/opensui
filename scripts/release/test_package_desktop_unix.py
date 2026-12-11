#!/usr/bin/env python3
"""Integration tests for stage-desktop-sidecar.sh and package-desktop-unix.sh."""

from __future__ import annotations

import io
import os
import pathlib
import shutil
import subprocess
import tarfile
import tempfile
import unittest

REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]
STAGE_SCRIPT = REPO_ROOT / "scripts" / "release" / "stage-desktop-sidecar.sh"
PACKAGE_SCRIPT = REPO_ROOT / "scripts" / "release" / "package-desktop-unix.sh"


def make_elf_x86_64() -> bytes:
    header = bytearray(64)
    header[0:4] = b"\x7fELF"
    header[4] = 2  # ELFCLASS64
    header[5] = 1  # ELFDATA2LSB
    header[6] = 1  # EV_CURRENT
    header[16:18] = (2).to_bytes(2, "little")
    header[18:20] = (62).to_bytes(2, "little")  # EM_X86_64
    return bytes(header) + b"\x00" * 64


def write_tar_gz(path: pathlib.Path, member_name: str, payload: bytes) -> None:
    with tarfile.open(path, "w:gz") as archive:
        info = tarfile.TarInfo(member_name)
        info.size = len(payload)
        info.mode = 0o755
        archive.addfile(info, io.BytesIO(payload))


def build_synthetic_deb(deb_path: pathlib.Path, work_dir: pathlib.Path, include_sidecar: bool) -> None:
    pkg_root = work_dir / "deb-pkg"
    bin_dir = pkg_root / "usr" / "bin"
    debian_dir = pkg_root / "DEBIAN"
    bin_dir.mkdir(parents=True, exist_ok=True)
    debian_dir.mkdir(parents=True, exist_ok=True)
    (debian_dir / "control").write_text(
        "Package: opensui-desktop\nVersion: 0.2.1\nArchitecture: amd64\nMaintainer: Test <test@opensui.invalid>\nDescription: test\n",
        encoding="utf-8",
    )
    desktop_bin = bin_dir / "opensui-desktop"
    desktop_bin.write_bytes(make_elf_x86_64())
    desktop_bin.chmod(0o755)
    if include_sidecar:
        sidecar_bin = bin_dir / "opensui"
        sidecar_bin.write_bytes(make_elf_x86_64())
        sidecar_bin.chmod(0o755)
    subprocess.run(["dpkg-deb", "--build", str(pkg_root), str(deb_path)], check=True, capture_output=True)


def build_synthetic_appimage(
    appimage_path: pathlib.Path,
    *,
    include_sidecar: bool,
    sidecar_payload: bytes | None = None,
) -> None:
    # Minimal executable wrapper implementing `--appimage-extract` into ./squashfs-root.
    import base64

    desktop_b64 = base64.b64encode(make_elf_x86_64()).decode("ascii")
    if include_sidecar:
        payload = sidecar_payload if sidecar_payload is not None else make_elf_x86_64()
        sidecar_b64 = base64.b64encode(payload).decode("ascii")
        sidecar_snippet = f"""
printf '%s' '{sidecar_b64}' | base64 -d > squashfs-root/usr/bin/opensui
chmod 0755 squashfs-root/usr/bin/opensui
"""
    else:
        sidecar_snippet = ""

    script = f"""#!/usr/bin/env bash
set -euo pipefail
if [[ "${{1:-}}" != "--appimage-extract" ]]; then
    echo "unexpected args: $*" >&2
    exit 1
fi
mkdir -p squashfs-root/usr/bin
printf '%s' '{desktop_b64}' | base64 -d > squashfs-root/usr/bin/opensui-desktop
chmod 0755 squashfs-root/usr/bin/opensui-desktop
{sidecar_snippet}
"""
    appimage_path.write_text(script, encoding="utf-8")
    appimage_path.chmod(0o755)


@unittest.skipUnless(os.name == "posix" and shutil.which("dpkg-deb") is not None, "requires POSIX and dpkg-deb")
class PackageDesktopUnixTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tempdir = tempfile.TemporaryDirectory()
        self.addCleanup(self.tempdir.cleanup)
        self.root = pathlib.Path(self.tempdir.name)

    def test_stage_desktop_sidecar_shell_wrapper_end_to_end(self) -> None:
        archive = self.root / "opensui-v0.2.1-x86_64-unknown-linux-gnu.tar.gz"
        dest_dir = self.root / "binaries"
        payload = make_elf_x86_64()
        write_tar_gz(archive, "opensui", payload)

        result = subprocess.run(
            [str(STAGE_SCRIPT), str(archive), "x86_64-unknown-linux-gnu", str(dest_dir)],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        staged = dest_dir / "opensui-x86_64-unknown-linux-gnu"
        self.assertTrue(staged.is_file())
        self.assertEqual(staged.read_bytes(), payload)
        self.assertTrue(os.access(staged, os.X_OK))

    def test_package_desktop_unix_verifies_deb_and_appimage_sidecar_and_rejects_missing(self) -> None:
        bundle_root = self.root / "bundle"
        (bundle_root / "deb").mkdir(parents=True)
        (bundle_root / "appimage").mkdir(parents=True)
        dist_dir = self.root / "dist"

        build_synthetic_deb(bundle_root / "deb" / "opensui-desktop_0.2.1_amd64.deb", self.root, include_sidecar=True)
        build_synthetic_appimage(
            bundle_root / "appimage" / "opensui-desktop_0.2.1_amd64.AppImage",
            include_sidecar=True,
        )

        ok_res = subprocess.run(
            [str(PACKAGE_SCRIPT), str(bundle_root), "x86_64-unknown-linux-gnu", "0.2.1", str(dist_dir)],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(ok_res.returncode, 0, ok_res.stderr)
        self.assertTrue((dist_dir / "opensui-desktop-v0.2.1-x86_64-unknown-linux-gnu.deb").is_file())
        self.assertTrue((dist_dir / "opensui-desktop-v0.2.1-x86_64-unknown-linux-gnu.AppImage").is_file())

        # Missing sidecar in AppImage must fail
        build_synthetic_appimage(
            bundle_root / "appimage" / "opensui-desktop_0.2.1_amd64.AppImage",
            include_sidecar=False,
        )
        fail_appimage = subprocess.run(
            [str(PACKAGE_SCRIPT), str(bundle_root), "x86_64-unknown-linux-gnu", "0.2.1", str(dist_dir)],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertNotEqual(fail_appimage.returncode, 0)
        self.assertIn("opensui sidecar", fail_appimage.stderr)

        # Missing sidecar in .deb must fail
        build_synthetic_deb(bundle_root / "deb" / "opensui-desktop_0.2.1_amd64.deb", self.root, include_sidecar=False)
        fail_deb = subprocess.run(
            [str(PACKAGE_SCRIPT), str(bundle_root), "x86_64-unknown-linux-gnu", "0.2.1", str(dist_dir)],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertNotEqual(fail_deb.returncode, 0)
        self.assertIn("usr/bin/opensui", fail_deb.stderr)


if __name__ == "__main__":
    unittest.main()
