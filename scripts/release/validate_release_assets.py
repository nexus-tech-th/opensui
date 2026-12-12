#!/usr/bin/env python3
"""Validate canonical OpenSUI release assets and their SHA256SUMS manifest."""

from __future__ import annotations

import argparse
import hashlib
import pathlib
import re
import stat
import subprocess
import sys
import tarfile
import zipfile

if __package__:
    from . import desktop_updater
else:
    import desktop_updater

CLI_TARGETS = [
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-pc-windows-msvc",
]
SEMVER_RE = re.compile(
    r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)"
    r"(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?"
)
MANIFEST_NAME = "SHA256SUMS.txt"
DMG_TRAILER_SIZE = 512
DMG_TRAILER_MAGIC = b"koly"
DMG_TRAILER_VERSION = 4


def sha256_file(path: pathlib.Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def canonical_assets(version: str, include_desktop: bool = False) -> list[str]:
    if not SEMVER_RE.fullmatch(version):
        raise ValueError(f"invalid bare semver version: {version!r}")
    assets = []
    for target in CLI_TARGETS:
        extension = "zip" if target.endswith("windows-msvc") else "tar.gz"
        assets.append(f"opensui-v{version}-{target}.{extension}")
    if include_desktop:
        assets.extend(
            [
                f"opensui-desktop-v{version}-aarch64-apple-darwin.dmg",
                f"opensui-desktop-v{version}-x86_64-apple-darwin.dmg",
                f"opensui-desktop-v{version}-x86_64-pc-windows-msvc-setup.exe",
                f"opensui-desktop-v{version}-x86_64-unknown-linux-gnu.deb",
                f"opensui-desktop-v{version}-x86_64-unknown-linux-gnu.AppImage",
            ]
        )
    return assets


def validate_dmg(path: pathlib.Path) -> str | None:
    size = path.stat().st_size
    if size == 0:
        return f"{path.name} is empty"
    if size < DMG_TRAILER_SIZE:
        return f"{path.name} is too small to contain a 512-byte UDIF trailer"
    with path.open("rb") as handle:
        handle.seek(-DMG_TRAILER_SIZE, 2)
        trailer = handle.read(DMG_TRAILER_SIZE)
    if len(trailer) != DMG_TRAILER_SIZE or not trailer.startswith(DMG_TRAILER_MAGIC):
        return f"{path.name} does not end with a UDIF 'koly' trailer"
    version = int.from_bytes(trailer[4:8], "big")
    trailer_size = int.from_bytes(trailer[8:12], "big")
    if version != DMG_TRAILER_VERSION or trailer_size != DMG_TRAILER_SIZE:
        return f"{path.name} has an invalid UDIF trailer version or size"
    return None


def validate_asset(path: pathlib.Path) -> str | None:
    name = path.name
    if name.endswith(".tar.gz"):
        with tarfile.open(path, "r:gz") as archive:
            members = archive.getmembers()
        names = [member.name for member in members]
        if names != ["opensui"]:
            return f"{name} entries must be exactly ['opensui'], got {names!r}"
        # A symlink, hard link, directory or device named "opensui" would pass the name
        # check; the installers reject those, so a release must never ship one.
        if not members[0].isreg():
            return f"{name}: 'opensui' must be a regular file, not a link, directory or device"
        return None
    if name.endswith(".zip"):
        with zipfile.ZipFile(path) as archive:
            infos = archive.infolist()
        names = [info.filename for info in infos]
        if names != ["opensui.exe"]:
            return f"{name} entries must be exactly ['opensui.exe'], got {names!r}"
        # Same rule as install.ps1: the Unix file type in the high bits must be "regular"
        # or absent (Windows tools leave it 0). A symlink or directory entry is rejected.
        file_type = stat.S_IFMT(infos[0].external_attr >> 16)
        if infos[0].is_dir() or file_type not in (0, stat.S_IFREG):
            return f"{name}: 'opensui.exe' must be a regular file"
        return None
    if name.endswith(".dmg"):
        return validate_dmg(path)
    if path.stat().st_size == 0:
        return f"{name} is empty"
    with path.open("rb") as handle:
        prefix = handle.read(8)
    if name.endswith(".exe"):
        if not prefix.startswith(b"MZ"):
            return f"{name} does not start with the PE 'MZ' header"
        return None
    if name.endswith(".deb"):
        if prefix != b"!<arch>\n":
            return f"{name} does not start with the Debian ar '!<arch>\\n' header"
        return None
    if name.endswith(".AppImage"):
        if not prefix.startswith(b"\x7fELF"):
            return f"{name} does not start with the ELF header"
        return None
    return f"{name} is not a supported release asset type"


def read_manifest(path: pathlib.Path) -> tuple[dict[str, str], list[str]]:
    entries: dict[str, str] = {}
    errors: list[str] = []
    try:
        lines = path.read_text(encoding="utf-8").splitlines()
    except OSError as error:
        return {}, [f"could not read {MANIFEST_NAME}: {error}"]
    for line_number, line in enumerate(lines, start=1):
        match = re.fullmatch(r"([0-9a-f]{64})  ([A-Za-z0-9][A-Za-z0-9._-]*)", line)
        if not match:
            errors.append(f"{MANIFEST_NAME}:{line_number} is not '<64 lowercase hex>  <filename>'")
            continue
        digest, name = match.groups()
        if name in entries:
            errors.append(f"{MANIFEST_NAME} contains duplicate entries for {name}")
            continue
        entries[name] = digest
    return entries, errors


def validate(
    root: pathlib.Path,
    version: str,
    include_desktop: bool,
    write_manifest: bool,
    include_updater: bool = False,
) -> tuple[list[str], list[str]]:
    errors: list[str] = []
    try:
        expected = canonical_assets(version, include_desktop)
    except ValueError as error:
        return [], [str(error)]

    if not root.is_dir():
        return expected, [f"release asset directory does not exist: {root}"]

    updater_assets: list[str] = []
    if include_updater:
        if not include_desktop:
            return expected, ["updater assets require desktop installers"]
        updater_assets = desktop_updater.extra_assets(version)
        expected.extend(updater_assets)
        try:
            desktop_updater.validate_feed(root, version)
        except (ValueError, OSError, subprocess.SubprocessError) as error:
            errors.append(f"updater validation failed: {error}")

    actual_digests: dict[str, str] = {}
    for name in expected:
        path = root / name
        if not path.is_file() or path.is_symlink():
            errors.append(f"missing release asset: {name}")
            continue
        try:
            if name in updater_assets:
                if name.endswith(".app.tar.gz"):
                    desktop_updater.validate_app(path, version)
                asset_error = None  # Feed and detached signatures checked together above.
            else:
                asset_error = validate_asset(path)
        except (OSError, ValueError, tarfile.TarError, zipfile.BadZipFile) as error:
            asset_error = f"could not inspect {name}: {error}"
        if asset_error:
            errors.append(asset_error)
            continue
        actual_digests[name] = sha256_file(path)

    unexpected = sorted(
        path.name
        for path in root.iterdir()
        if path.is_file() and path.name not in expected and path.name != MANIFEST_NAME
    )
    if unexpected:
        errors.append(f"unexpected files in release asset directory: {unexpected!r}")

    expected_digests = {name: actual_digests[name] for name in expected if name in actual_digests}
    manifest_path = root / MANIFEST_NAME
    if manifest_path.is_symlink():
        errors.append(f"{MANIFEST_NAME} must not be a symlink")
    elif manifest_path.exists():
        manifest_entries, manifest_errors = read_manifest(manifest_path)
        errors.extend(manifest_errors)
        if manifest_entries != expected_digests:
            missing = sorted(set(expected_digests) - set(manifest_entries))
            extra = sorted(set(manifest_entries) - set(expected_digests))
            mismatched = sorted(
                name
                for name in set(expected_digests) & set(manifest_entries)
                if manifest_entries[name] != expected_digests[name]
            )
            details = []
            if missing:
                details.append(f"missing entries {missing!r}")
            if extra:
                details.append(f"extra entries {extra!r}")
            if mismatched:
                details.append(f"digest mismatches {mismatched!r}")
            if not details and not manifest_errors:
                details.append("manifest entries differ")
            if details:
                errors.append(f"{MANIFEST_NAME} is not exact: {'; '.join(details)}")
    elif not write_manifest:
        errors.append(f"missing {MANIFEST_NAME}")

    if errors:
        return expected, errors

    if write_manifest and not manifest_path.exists():
        lines = [f"{expected_digests[name]}  {name}" for name in expected]
        manifest_path.write_text("\n".join(lines) + "\n", encoding="utf-8")
    return expected, []


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--assets-dir", required=True, type=pathlib.Path)
    parser.add_argument("--version", required=True)
    parser.add_argument("--include-desktop", action="store_true")
    parser.add_argument("--include-updater", action="store_true")
    parser.add_argument("--write-manifest", action="store_true")
    parser.add_argument("--write-asset-list", type=pathlib.Path)
    args = parser.parse_args()

    expected, errors = validate(
        args.assets_dir, args.version, args.include_desktop, args.write_manifest, args.include_updater
    )
    if errors:
        for error in errors:
            print(f"error: {error}", file=sys.stderr)
        return 1

    if args.write_asset_list:
        upload_names = expected + [MANIFEST_NAME]
        args.write_asset_list.write_text("\n".join(upload_names) + "\n", encoding="utf-8")

    print(f"validated {len(expected)} canonical release artifacts and exact {MANIFEST_NAME}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
