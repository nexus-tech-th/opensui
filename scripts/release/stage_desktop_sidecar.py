#!/usr/bin/env python3
"""Safely extract and verify the OpenSUI CLI sidecar binary for Tauri bundling."""

from __future__ import annotations

import argparse
import hashlib
import os
import pathlib
import stat
import subprocess
import sys
import tarfile
import tempfile
import zipfile

MAX_SIDECAR_BYTES = 256 * 1024 * 1024

ELF_MACHINES = {
    "x86_64-unknown-linux-gnu": 62,
    "aarch64-unknown-linux-gnu": 183,
}

MACHO_CPUTYPES = {
    "x86_64-apple-darwin": (0x01000007, "x86_64"),
    "aarch64-apple-darwin": (0x0100000C, "arm64"),
}

PE_MACHINES = {
    "x86_64-pc-windows-msvc": 0x8664,
}

SUPPORTED_TARGETS = set(ELF_MACHINES) | set(MACHO_CPUTYPES) | set(PE_MACHINES)


class SidecarStagingError(RuntimeError):
    """Raised when archive validation, binary verification, or staging fails."""


def expected_sidecar_filename(target: str) -> str:
    if target not in SUPPORTED_TARGETS:
        raise SidecarStagingError(f"unsupported sidecar target triple: {target}")
    if target in PE_MACHINES:
        return f"opensui-{target}.exe"
    return f"opensui-{target}"


def expected_archive_member(target: str) -> str:
    if target in PE_MACHINES:
        return "opensui.exe"
    return "opensui"


def extract_verified_binary(archive_path: pathlib.Path, target: str) -> bytes:
    if target not in SUPPORTED_TARGETS:
        raise SidecarStagingError(f"unsupported sidecar target triple: {target}")
    if not archive_path.is_file():
        raise SidecarStagingError(f"CLI archive does not exist: {archive_path}")

    expected_member = expected_archive_member(target)
    name = archive_path.name
    if target in PE_MACHINES:
        if not name.endswith(".zip"):
            raise SidecarStagingError(
                f"Windows target {target} requires a .zip CLI archive, got: {archive_path}"
            )
        payload = _extract_from_zip(archive_path, expected_member)
    else:
        if not name.endswith(".tar.gz"):
            raise SidecarStagingError(
                f"Unix target {target} requires a .tar.gz CLI archive, got: {archive_path}"
            )
        payload = _extract_from_tar_gz(archive_path, expected_member)

    verify_binary_matches_target(payload, target)
    return payload


def _extract_from_tar_gz(archive_path: pathlib.Path, expected_member: str) -> bytes:
    try:
        with tarfile.open(archive_path, "r:gz") as archive:
            members = archive.getmembers()
            names = [member.name for member in members]
            if names != [expected_member]:
                raise SidecarStagingError(
                    f"{archive_path.name} entries must be exactly [{expected_member!r}], got {names!r}"
                )
            member = members[0]
            if not member.isreg():
                raise SidecarStagingError(
                    f"{archive_path.name}: {expected_member!r} must be a regular file"
                )
            if member.size <= 0 or member.size > MAX_SIDECAR_BYTES:
                raise SidecarStagingError(
                    f"{archive_path.name}: {expected_member!r} has invalid size {member.size}"
                )
            handle = archive.extractfile(member)
            if handle is None:
                raise SidecarStagingError(
                    f"{archive_path.name}: could not read {expected_member!r}"
                )
            with handle:
                data = handle.read(MAX_SIDECAR_BYTES + 1)
    except (OSError, tarfile.TarError) as error:
        raise SidecarStagingError(f"failed to read tar.gz archive {archive_path}: {error}") from error

    if len(data) != member.size or len(data) > MAX_SIDECAR_BYTES:
        raise SidecarStagingError(
            f"{archive_path.name}: extracted byte length {len(data)} did not match header size {member.size}"
        )
    return data


def _extract_from_zip(archive_path: pathlib.Path, expected_member: str) -> bytes:
    try:
        with zipfile.ZipFile(archive_path, "r") as archive:
            infos = archive.infolist()
            names = [info.filename for info in infos]
            if names != [expected_member]:
                raise SidecarStagingError(
                    f"{archive_path.name} entries must be exactly [{expected_member!r}], got {names!r}"
                )
            info = infos[0]
            file_type = stat.S_IFMT(info.external_attr >> 16)
            if info.is_dir() or file_type not in (0, stat.S_IFREG):
                raise SidecarStagingError(
                    f"{archive_path.name}: {expected_member!r} must be a regular file"
                )
            if info.file_size <= 0 or info.file_size > MAX_SIDECAR_BYTES:
                raise SidecarStagingError(
                    f"{archive_path.name}: {expected_member!r} has invalid size {info.file_size}"
                )
            with archive.open(info, "r") as handle:
                data = handle.read(MAX_SIDECAR_BYTES + 1)
    except (OSError, zipfile.BadZipFile) as error:
        raise SidecarStagingError(f"failed to read zip archive {archive_path}: {error}") from error

    if len(data) != info.file_size or len(data) > MAX_SIDECAR_BYTES:
        raise SidecarStagingError(
            f"{archive_path.name}: extracted byte length {len(data)} did not match header size {info.file_size}"
        )
    return data


def verify_binary_matches_target(data: bytes, target: str) -> None:
    if target in ELF_MACHINES:
        expected_machine = ELF_MACHINES[target]
        if len(data) < 20 or not data.startswith(b"\x7fELF"):
            raise SidecarStagingError(f"{target}: staged binary does not start with ELF magic")
        if data[4] != 2 or data[5] != 1:
            raise SidecarStagingError(
                f"{target}: staged ELF binary must be 64-bit little-endian (class={data[4]}, data={data[5]})"
            )
        actual_machine = int.from_bytes(data[18:20], "little")
        if actual_machine != expected_machine:
            raise SidecarStagingError(
                f"{target}: ELF e_machine mismatch (expected {expected_machine}, got {actual_machine})"
            )
        return

    if target in MACHO_CPUTYPES:
        expected_cputype, _expected_lipo_arch = MACHO_CPUTYPES[target]
        if len(data) < 8 or data[:4] != b"\xcf\xfa\xed\xfe":
            raise SidecarStagingError(
                f"{target}: staged binary is not a 64-bit little-endian Mach-O executable"
            )
        actual_cputype = int.from_bytes(data[4:8], "little")
        if actual_cputype != expected_cputype:
            raise SidecarStagingError(
                f"{target}: Mach-O cputype mismatch (expected 0x{expected_cputype:08x}, got 0x{actual_cputype:08x})"
            )
        return

    if target in PE_MACHINES:
        expected_machine = PE_MACHINES[target]
        if len(data) < 0x40 or not data.startswith(b"MZ"):
            raise SidecarStagingError(f"{target}: staged binary does not start with PE 'MZ' header")
        pe_offset = int.from_bytes(data[0x3C:0x40], "little")
        if pe_offset < 0x40 or pe_offset + 6 > len(data):
            raise SidecarStagingError(f"{target}: staged binary has an invalid PE header offset")
        if data[pe_offset : pe_offset + 4] != b"PE\x00\x00":
            raise SidecarStagingError(f"{target}: staged binary is missing 'PE\\0\\0' signature")
        actual_machine = int.from_bytes(data[pe_offset + 4 : pe_offset + 6], "little")
        if actual_machine != expected_machine:
            raise SidecarStagingError(
                f"{target}: PE COFF machine mismatch (expected 0x{expected_machine:04x}, got 0x{actual_machine:04x})"
            )
        return

    raise SidecarStagingError(f"unsupported sidecar target triple: {target}")


def verify_macos_lipo(path: pathlib.Path, target: str) -> None:
    if sys.platform != "darwin" or target not in MACHO_CPUTYPES:
        return
    _cputype, expected_arch = MACHO_CPUTYPES[target]
    result = subprocess.run(
        ["lipo", "-archs", str(path)],
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode != 0:
        raise SidecarStagingError(f"lipo -archs failed for {path}: {result.stderr.strip()}")
    actual_archs = result.stdout.strip()
    if actual_archs != expected_arch:
        raise SidecarStagingError(
            f"macOS sidecar architecture mismatch for {path}: expected {expected_arch!r}, got {actual_archs!r}"
        )


def stage_sidecar(
    archive_path: pathlib.Path,
    target: str,
    dest_dir: pathlib.Path,
) -> pathlib.Path:
    payload = extract_verified_binary(archive_path, target)
    dest_dir.mkdir(parents=True, exist_ok=True)
    dest_path = dest_dir / expected_sidecar_filename(target)

    fd, tmp_name = tempfile.mkstemp(prefix=".opensui-sidecar-", dir=str(dest_dir))
    tmp_path = pathlib.Path(tmp_name)
    try:
        with os.fdopen(fd, "wb") as handle:
            handle.write(payload)
            handle.flush()
            os.fsync(handle.fileno())
        if os.name != "nt":
            os.chmod(tmp_path, 0o755)
        verify_macos_lipo(tmp_path, target)
        os.replace(tmp_path, dest_path)
    except Exception:
        if tmp_path.exists():
            tmp_path.unlink()
        raise

    return dest_path


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archive", required=True, type=pathlib.Path)
    parser.add_argument("--target", required=True)
    parser.add_argument(
        "--dest-dir",
        type=pathlib.Path,
        default=pathlib.Path("apps/desktop/src-tauri/binaries"),
    )
    args = parser.parse_args(argv)

    try:
        dest_path = stage_sidecar(args.archive, args.target, args.dest_dir)
    except SidecarStagingError as error:
        print(f"stage-desktop-sidecar: error: {error}", file=sys.stderr)
        return 1

    digest = hashlib.sha256(dest_path.read_bytes()).hexdigest()
    size = dest_path.stat().st_size
    print(f"stage-desktop-sidecar: staged {dest_path} ({size} bytes, sha256={digest})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
