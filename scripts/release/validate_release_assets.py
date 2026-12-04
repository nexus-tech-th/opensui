#!/usr/bin/env python3
"""Validate canonical OpenSUI release assets and their SHA256SUMS manifest."""

from __future__ import annotations

import argparse
import hashlib
import pathlib
import re
import stat
import sys
import tarfile
import zipfile

TARGETS = [
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-pc-windows-msvc",
]
SEMVER_RE = re.compile(
    r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)"
    r"(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?"
    r"(\+[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?"
)
MANIFEST_NAME = "SHA256SUMS.txt"


def sha256_file(path: pathlib.Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def canonical_assets(version: str, desktop_asset: str) -> list[str]:
    if not SEMVER_RE.fullmatch(version):
        raise ValueError(f"invalid bare semver version: {version!r}")
    assets = []
    for target in TARGETS:
        extension = "zip" if target.endswith("windows-msvc") else "tar.gz"
        assets.append(f"opensui-v{version}-{target}.{extension}")
    if desktop_asset:
        desktop_pattern = re.compile(
            rf"opensui-desktop-v{re.escape(version)}-(?:aarch64|x86_64)-apple-darwin\.dmg"
        )
        if not desktop_pattern.fullmatch(desktop_asset):
            raise ValueError(f"desktop asset has a non-canonical name: {desktop_asset!r}")
        assets.append(desktop_asset)
    return assets


def validate_archive(path: pathlib.Path) -> str | None:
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
        if path.stat().st_size == 0:
            return f"{name} is empty"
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
        match = re.fullmatch(r"([0-9a-f]{64})  (\S+)", line)
        if not match:
            errors.append(f"{MANIFEST_NAME}:{line_number} is not '<64 lowercase hex>  <filename>'")
            continue
        digest, name = match.groups()
        if name in entries:
            errors.append(f"{MANIFEST_NAME} contains duplicate entries for {name}")
            continue
        entries[name] = digest
    return entries, errors


def validate(root: pathlib.Path, version: str, desktop_asset: str, write_manifest: bool) -> tuple[list[str], list[str]]:
    errors: list[str] = []
    try:
        expected = canonical_assets(version, desktop_asset)
    except ValueError as error:
        return [], [str(error)]

    if not root.is_dir():
        return expected, [f"release asset directory does not exist: {root}"]

    actual_digests: dict[str, str] = {}
    for name in expected:
        path = root / name
        if not path.is_file():
            errors.append(f"missing release asset: {name}")
            continue
        try:
            archive_error = validate_archive(path)
        except (OSError, tarfile.TarError, zipfile.BadZipFile) as error:
            archive_error = f"could not inspect {name}: {error}"
        if archive_error:
            errors.append(archive_error)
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
    if manifest_path.exists():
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
    parser.add_argument("--desktop-asset", default="")
    parser.add_argument("--write-manifest", action="store_true")
    parser.add_argument("--write-asset-list", type=pathlib.Path)
    args = parser.parse_args()

    expected, errors = validate(args.assets_dir, args.version, args.desktop_asset, args.write_manifest)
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
