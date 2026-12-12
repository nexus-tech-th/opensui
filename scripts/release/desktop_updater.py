#!/usr/bin/env python3
"""Opt-in Tauri update packages for the verified OpenSUI desktop release."""

from __future__ import annotations

import argparse
import base64
import json
import os
import plistlib
import re
import subprocess
import sys
import tarfile
from pathlib import Path, PurePosixPath

REPOSITORY = "nexus-tech-th/opensui"
FEED = "latest.json"
MAX_PACKAGE = 512 * 1024 * 1024
CLI = Path(__file__).resolve().parents[2] / "apps/desktop/node_modules/@tauri-apps/cli/tauri.js"
SUFFIXES = {
    "darwin-aarch64": "aarch64-apple-darwin.app.tar.gz",
    "darwin-x86_64": "x86_64-apple-darwin.app.tar.gz",
    "windows-x86_64": "x86_64-pc-windows-msvc-setup.exe",
    "linux-x86_64-appimage": "x86_64-unknown-linux-gnu.AppImage",
    "linux-x86_64-deb": "x86_64-unknown-linux-gnu.deb",
}


def packages(version: str) -> dict[str, str]:
    if not re.fullmatch(r"(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}(?:-[a-zA-Z0-9-]+(?:\.[a-zA-Z0-9-]+)*)?", version):
        raise ValueError("invalid updater release version")
    return {key: f"opensui-desktop-v{version}-{suffix}" for key, suffix in SUFFIXES.items()}


def extra_assets(version: str) -> list[str]:
    names = list(packages(version).values())
    return [name for name in names if name.endswith(".app.tar.gz")] + [name + ".sig" for name in names] + [FEED]


def public_key() -> str:
    key = os.environ.get("OPENSUI_UPDATER_PUBLIC_KEY", "")
    try:
        raw = base64.b64decode(key, validate=True)
        if re.fullmatch(rb"untrusted comment: minisign public key: [0-9A-Fa-f]{16}\r?\n[a-zA-Z0-9+/]{56}\r?\n?", raw):
            data = base64.b64decode(raw.splitlines()[1], validate=True)
            if len(data) == 42 and data[:2] == b"Ed":
                return key
    except ValueError:
        pass
    raise ValueError("a valid Tauri OPENSUI_UPDATER_PUBLIC_KEY is required")


def configure() -> None:
    enabled = os.environ.get("ENABLE_DESKTOP_UPDATER", "")
    if enabled in ("", "false"):
        return
    if enabled != "true":
        raise ValueError("ENABLE_DESKTOP_UPDATER must be true or false")
    if os.environ.get("GITHUB_REPOSITORY") != REPOSITORY:
        raise ValueError("the pinned updater feed belongs to a different repository")
    key = public_key()
    with Path(os.environ["GITHUB_OUTPUT"]).open("a", encoding="utf-8") as output:
        output.write(f"enabled=true\npublic_key={key}\n")


def validate_app(path: Path, version: str) -> None:
    """Validate without extracting an artifact into a privileged release job."""
    cpu = b"\x0c" if path.name.endswith("-aarch64-apple-darwin.app.tar.gz") else b"\x07"
    macho = b"\xcf\xfa\xed\xfe" + cpu + b"\x00\x00\x01"
    required = {"OpenSUI.app/Contents/MacOS/opensui", "OpenSUI.app/Contents/MacOS/opensui-desktop"}
    plist = "OpenSUI.app/Contents/Info.plist"
    seen: set[str] = set()
    with tarfile.open(path, "r:gz") as archive:
        for member in archive:
            name = PurePosixPath(member.name)
            if (not name.parts or name.parts[0] != "OpenSUI.app" or ".." in name.parts
                    or member.name != str(name) or member.name in seen
                    or not (member.isdir() or member.isreg())):
                raise ValueError("unsafe or duplicate macOS update entry")
            seen.add(member.name)
            if member.name in required:
                if not member.isreg() or not member.mode & 0o111 or not member.size:
                    raise ValueError("macOS updater is missing an executable")
                handle = archive.extractfile(member)
                if not handle or handle.read(8) != macho:
                    raise ValueError("macOS updater executable architecture mismatch")
            if member.name == plist:
                if not member.isreg() or not 0 < member.size <= 1024 * 1024:
                    raise ValueError("invalid macOS updater Info.plist")
                handle = archive.extractfile(member)
                info = plistlib.loads(handle.read()) if handle else {}
                if (not isinstance(info, dict) or info.get("CFBundleExecutable") != "opensui-desktop"
                        or info.get("CFBundleIdentifier") != "dev.opensui.desktop"
                        or info.get("CFBundleShortVersionString") != version):
                    raise ValueError("macOS updater app identity or version mismatch")
    if not required.union({plist}) <= seen:
        raise ValueError("incomplete macOS updater bundle")


def archive_app(root: Path, version: str, target: str, bundle: Path) -> None:
    if target not in ("aarch64-apple-darwin", "x86_64-apple-darwin"):
        raise ValueError("unsupported macOS update target")
    apps = list((bundle / "macos").glob("*.app"))
    if len(apps) != 1 or apps[0].is_symlink() or not apps[0].is_dir():
        raise ValueError("expected exactly one macOS app")
    destination = root / f"opensui-desktop-v{version}-{target}.app.tar.gz"
    with tarfile.open(destination, "x:gz") as archive:
        archive.add(apps[0], arcname="OpenSUI.app")
    validate_app(destination, version)


def require_regular(path: Path, limit: int) -> None:
    if path.is_symlink() or not path.is_file() or not 0 < path.stat().st_size <= limit:
        raise ValueError(f"missing or invalid updater asset: {path.name}")


def feed_bytes(root: Path, version: str) -> bytes:
    platforms = {}
    for platform, name in packages(version).items():
        sig = root / (name + ".sig")
        require_regular(sig, 4096)
        platforms[platform] = {
            "url": f"https://github.com/{REPOSITORY}/releases/download/v{version}/{name}",
            "signature": sig.read_text(encoding="ascii").strip(),
        }
    return (json.dumps({"version": version, "platforms": platforms}, indent=2) + "\n").encode()


def verify_signatures(root: Path, version: str) -> None:
    key = public_key()
    names = packages(version).values()
    for name in names:
        require_regular(root / name, MAX_PACKAGE)
    # Verify payloads even when an attacker has recomputed the checksum file.
    verifier = Path(__file__).with_name("verify_updater.mjs")
    result = subprocess.run(
        ["node", str(verifier), str(root), version, *names],
        env={"PATH": os.environ["PATH"], "OPENSUI_UPDATER_PUBLIC_KEY": key},
        stdin=subprocess.DEVNULL, timeout=180, check=False,
    )
    if result.returncode:
        raise ValueError("invalid updater signature, signed filename, version or public key")


def validate_feed(root: Path, version: str) -> None:
    require_regular(root / FEED, 65536)
    if (root / FEED).read_bytes() != feed_bytes(root, version):
        raise ValueError("updater feed does not match canonical package URLs and signatures")
    verify_signatures(root, version)


def sign(root: Path, version: str) -> None:
    # Never put key material on argv, in workspace files or in build processes.
    key = os.environ.pop("TAURI_SIGNING_PRIVATE_KEY", "")
    password = os.environ.pop("TAURI_SIGNING_PRIVATE_KEY_PASSWORD", "")
    if not key.strip() or not password or not CLI.is_file():
        raise ValueError("the pinned Tauri CLI, encrypted private key and password are required")
    public_key()
    from validate_release_assets import validate_asset

    names = packages(version).values()
    for name in names:
        path = root / name
        require_regular(path, MAX_PACKAGE)
        if name.endswith(".app.tar.gz"):
            validate_app(path, version)
        elif validate_asset(path):
            raise ValueError(f"invalid updater package: {name}")
    if any(os.path.lexists(root / name) for name in [FEED, *(n + ".sig" for n in names)]):
        raise ValueError("refusing to reuse existing updater signatures or feed")
    for name in names:
        # The CLI may include input in its diagnostics. Suppress both streams,
        # including when parsing a malformed private key or password fails.
        result = subprocess.run(
            ["node", str(CLI), "signer", "sign", "--app-version", version, str(root / name)],
            env={"PATH": os.environ["PATH"], "CI": "true",
                 "TAURI_SIGNING_PRIVATE_KEY": key, "TAURI_SIGNING_PRIVATE_KEY_PASSWORD": password},
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            timeout=180, check=False,
        )
        if result.returncode:
            raise ValueError(f"Tauri signing failed for {name}")
    contents = feed_bytes(root, version)
    verify_signatures(root, version)
    with (root / FEED).open("xb") as feed:
        feed.write(contents)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=("configure", "archive-app", "sign"))
    parser.add_argument("--assets-dir", type=Path, default=Path("release-assets"))
    args = parser.parse_args()
    try:
        if args.command == "configure":
            configure()
        else:
            version = os.environ["RELEASE_VERSION"]
            packages(version)
            if args.command == "archive-app":
                target = os.environ["TARGET"]
                bundle = Path("apps/desktop/src-tauri/target") / target / "release/bundle"
                archive_app(args.assets_dir, version, target, bundle)
            else:
                sign(args.assets_dir, version)
    except (ValueError, tarfile.TarError, OSError, KeyError, subprocess.SubprocessError) as error:
        print(f"desktop-updater: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
