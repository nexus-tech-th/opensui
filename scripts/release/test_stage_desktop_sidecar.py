#!/usr/bin/env python3
"""Unit tests for stage_desktop_sidecar.py."""

from __future__ import annotations

import io
import os
import pathlib
import stat
import tarfile
import tempfile
import unittest
import zipfile

import stage_desktop_sidecar as sidecar


def make_elf_binary(machine: int) -> bytes:
    header = bytearray(64)
    header[0:4] = b"\x7fELF"
    header[4] = 2  # ELFCLASS64
    header[5] = 1  # ELFDATA2LSB
    header[6] = 1  # EV_CURRENT
    header[16:18] = (2).to_bytes(2, "little")  # ET_EXEC
    header[18:20] = machine.to_bytes(2, "little")
    return bytes(header) + b"\x00" * 64


def make_macho_binary(cputype: int) -> bytes:
    header = bytearray(32)
    header[0:4] = b"\xcf\xfa\xed\xfe"  # MH_MAGIC_64
    header[4:8] = cputype.to_bytes(4, "little")
    return bytes(header) + b"\x00" * 64


def make_pe_binary(machine: int) -> bytes:
    data = bytearray(128)
    data[0:2] = b"MZ"
    pe_offset = 0x40
    data[0x3C:0x40] = pe_offset.to_bytes(4, "little")
    data[pe_offset : pe_offset + 4] = b"PE\x00\x00"
    data[pe_offset + 4 : pe_offset + 6] = machine.to_bytes(2, "little")
    return bytes(data)


def write_tar_gz(path: pathlib.Path, member_name: str, payload: bytes, *, symlink: str | None = None) -> None:
    with tarfile.open(path, "w:gz") as archive:
        info = tarfile.TarInfo(member_name)
        if symlink is not None:
            info.type = tarfile.SYMTYPE
            info.linkname = symlink
            archive.addfile(info)
        else:
            info.size = len(payload)
            info.mode = 0o755
            archive.addfile(info, io.BytesIO(payload))


def write_zip(path: pathlib.Path, member_name: str, payload: bytes) -> None:
    with zipfile.ZipFile(path, "w") as archive:
        archive.writestr(member_name, payload)


class StageDesktopSidecarTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tempdir = tempfile.TemporaryDirectory()
        self.addCleanup(self.tempdir.cleanup)
        self.root = pathlib.Path(self.tempdir.name)
        self.dest = self.root / "binaries"

    def test_stages_linux_x86_64_and_aarch64_elf_binaries_with_executable_mode(self) -> None:
        for target, machine in [
            ("x86_64-unknown-linux-gnu", 62),
            ("aarch64-unknown-linux-gnu", 183),
        ]:
            with self.subTest(target=target):
                payload = make_elf_binary(machine)
                archive = self.root / f"opensui-v0.2.1-{target}.tar.gz"
                write_tar_gz(archive, "opensui", payload)

                staged = sidecar.stage_sidecar(archive, target, self.dest)
                self.assertEqual(staged, self.dest / f"opensui-{target}")
                self.assertEqual(staged.read_bytes(), payload)
                if os.name != "nt":
                    mode = stat.S_IMODE(staged.stat().st_mode)
                    self.assertEqual(mode, 0o755)

    def test_stages_macos_macho_binaries_and_checks_architecture(self) -> None:
        for target, cputype in [
            ("aarch64-apple-darwin", 0x0100000C),
            ("x86_64-apple-darwin", 0x01000007),
        ]:
            with self.subTest(target=target):
                payload = make_macho_binary(cputype)
                archive = self.root / f"opensui-v0.2.1-{target}.tar.gz"
                write_tar_gz(archive, "opensui", payload)

                staged = sidecar.stage_sidecar(archive, target, self.dest)
                self.assertEqual(staged, self.dest / f"opensui-{target}")
                self.assertEqual(staged.read_bytes(), payload)

    def test_stages_windows_pe_amd64_binary_with_exe_suffix(self) -> None:
        target = "x86_64-pc-windows-msvc"
        payload = make_pe_binary(0x8664)
        archive = self.root / f"opensui-v0.2.1-{target}.zip"
        write_zip(archive, "opensui.exe", payload)

        staged = sidecar.stage_sidecar(archive, target, self.dest)
        self.assertEqual(staged, self.dest / f"opensui-{target}.exe")
        self.assertEqual(staged.read_bytes(), payload)

    def test_rejects_architecture_mismatch_and_invalid_magic(self) -> None:
        # x86_64 ELF passed for aarch64 target
        wrong_elf = self.root / "wrong-elf.tar.gz"
        write_tar_gz(wrong_elf, "opensui", make_elf_binary(62))
        with self.assertRaisesRegex(sidecar.SidecarStagingError, "e_machine mismatch"):
            sidecar.stage_sidecar(wrong_elf, "aarch64-unknown-linux-gnu", self.dest)

        # arm64 Mach-O passed for x86_64-apple-darwin
        wrong_macho = self.root / "wrong-macho.tar.gz"
        write_tar_gz(wrong_macho, "opensui", make_macho_binary(0x0100000C))
        with self.assertRaisesRegex(sidecar.SidecarStagingError, "cputype mismatch"):
            sidecar.stage_sidecar(wrong_macho, "x86_64-apple-darwin", self.dest)

        # x86 32-bit PE passed for x86_64-pc-windows-msvc
        wrong_pe = self.root / "wrong-pe.zip"
        write_zip(wrong_pe, "opensui.exe", make_pe_binary(0x014C))
        with self.assertRaisesRegex(sidecar.SidecarStagingError, "machine mismatch"):
            sidecar.stage_sidecar(wrong_pe, "x86_64-pc-windows-msvc", self.dest)

        # Plain shell script rejected as non-ELF
        script = self.root / "script.tar.gz"
        write_tar_gz(script, "opensui", b"#!/bin/sh\necho hi\n")
        with self.assertRaisesRegex(sidecar.SidecarStagingError, "ELF magic"):
            sidecar.stage_sidecar(script, "x86_64-unknown-linux-gnu", self.dest)

    def test_rejects_symlinks_extra_entries_and_path_traversal(self) -> None:
        symlink_archive = self.root / "symlink.tar.gz"
        write_tar_gz(symlink_archive, "opensui", b"", symlink="/bin/sh")
        with self.assertRaisesRegex(sidecar.SidecarStagingError, "regular file"):
            sidecar.stage_sidecar(symlink_archive, "x86_64-unknown-linux-gnu", self.dest)

        traversal_archive = self.root / "traversal.tar.gz"
        write_tar_gz(traversal_archive, "../opensui", make_elf_binary(62))
        with self.assertRaisesRegex(sidecar.SidecarStagingError, "entries must be exactly"):
            sidecar.stage_sidecar(traversal_archive, "x86_64-unknown-linux-gnu", self.dest)

        extra_zip = self.root / "extra.zip"
        with zipfile.ZipFile(extra_zip, "w") as archive:
            archive.writestr("opensui.exe", make_pe_binary(0x8664))
            archive.writestr("extra.txt", b"surprise")
        with self.assertRaisesRegex(sidecar.SidecarStagingError, "entries must be exactly"):
            sidecar.stage_sidecar(extra_zip, "x86_64-pc-windows-msvc", self.dest)

        self.assertFalse(self.dest.exists())


if __name__ == "__main__":
    unittest.main()
