#!/usr/bin/env python3
"""Developer ID setup for Tauri, read-only app checks, and signing of the separate DMG."""

from __future__ import annotations

import argparse
import base64
import binascii
import json
import os
from pathlib import Path
import re
import secrets
import shlex
import shutil
import subprocess
import sys
import tarfile
import tempfile


class SigningError(RuntimeError):
    pass


def required(name: str, pattern: str = r".+") -> str:
    value = os.environ.get(name, "")
    if not value.strip() or not re.fullmatch(pattern, value):
        raise SigningError(f"missing or invalid {name}")
    return value


def run(*args, stdin=None) -> bytes:
    # Never include credential helper output, exception arguments or input in CI errors.
    result = subprocess.run(args, input=stdin, capture_output=True, check=False)
    if result.returncode:
        raise SigningError(f"{args[0]} {args[1]} failed (exit {result.returncode})")
    return result.stdout


def prepare(work: Path, fingerprint: str) -> None:
    required("APPLE_API_KEY", r"[A-Z0-9]{10}")
    required("APPLE_API_ISSUER", r"[\da-fA-F]{8}(?:-[\da-fA-F]{4}){3}-[\da-fA-F]{12}")
    password = required("APPLE_CERTIFICATE_PASSWORD")
    certificate = base64.b64decode(required("APPLE_CERTIFICATE"), validate=True)
    api_key = base64.b64decode(required("APPLE_API_KEY_BASE64"), validate=True)
    for name in ("APPLE_CERTIFICATE_PASSWORD", "APPLE_CERTIFICATE", "APPLE_API_KEY_BASE64"):
        del os.environ[name]
    if not api_key.startswith(b"-----BEGIN PRIVATE KEY-----"):
        raise SigningError("expected a base64-encoded App Store Connect .p8 file")

    work.mkdir(mode=0o700)
    keychain = work / "signing.keychain-db"
    original = shlex.split(run("security", "list-keychains", "-d", "user").decode())
    (work / "keychains.json").write_text(json.dumps(original))
    # This random password protects only the disposable runner keychain.
    temporary_password = secrets.token_hex(32)
    run("security", "create-keychain", "-p", temporary_password, keychain)
    run("security", "set-keychain-settings", "-lut", "7200", keychain)
    run("security", "unlock-keychain", "-p", temporary_password, keychain)
    with tempfile.TemporaryDirectory(dir=work) as scratch:
        # security import -P would put the P12 password on the command line. Decode
        # via stdin into a 0600 file in a private directory only for the import.
        p12, pem = Path(scratch) / "identity.p12", Path(scratch) / "identity.pem"
        p12.write_bytes(certificate)
        args = ["openssl", "pkcs12", "-in", p12, "-nodes", "-out", pem, "-passin", "stdin"]
        if run("openssl", "version").startswith(b"OpenSSL 3"):
            args.append("-legacy")  # also support Keychain Access exports using RC2
        run(*args, stdin=password.encode() + b"\n")
        run("security", "import", pem, "-f", "pemseq", "-t", "agg", "-P", "", "-x",
            "-T", "/usr/bin/codesign", "-k", keychain)
    run("security", "set-key-partition-list", "-S", "apple-tool:,apple:,codesign:",
        "-s", "-k", temporary_password, keychain)
    identities = run("security", "find-identity", "-v", "-p", "codesigning", keychain).decode()
    if not re.search(rf'\b{fingerprint} "Developer ID Application: ', identities):
        raise SigningError("no valid Developer ID Application identity matching MACOS_CERTIFICATE_SHA1")
    run("security", "list-keychains", "-d", "user", "-s", keychain, *original)
    (work / "AuthKey.p8").write_bytes(api_key)
    config = {"bundle": {"macOS": {"signingIdentity": fingerprint, "hardenedRuntime": True}}}
    (work / "tauri.signing.json").write_text(json.dumps(config))


def cleanup(work: Path) -> None:
    if not work.exists():
        return
    keychain = work / "signing.keychain-db"
    try:
        if (work / "keychains.json").is_file():
            original = json.loads((work / "keychains.json").read_text())
            run("security", "list-keychains", "-d", "user", "-s", *original)
    finally:
        try:
            if keychain.exists():
                run("security", "delete-keychain", keychain)
        finally:
            shutil.rmtree(work)


def verify_signature(path: Path, fingerprint: str) -> None:
    if path.is_symlink() or not path.exists():
        raise SigningError(f"missing or linked signing target {path.name}")
    # Test the leaf itself, including the Developer ID Application certificate OID.
    requirement = ('=anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] '
                   f'exists and certificate leaf = H"{fingerprint}"')
    run("codesign", "--verify", "--strict", "--all-architectures", "-R", requirement, path)


def verify_app(app: Path, fingerprint: str) -> None:
    run("codesign", "--verify", "--deep", "--strict", app)
    verify_signature(app, fingerprint)
    for name in ("opensui-desktop", "opensui"):
        verify_signature(app / "Contents" / "MacOS" / name, fingerprint)
    # A skipped notary submission or a failed stapler invocation must block packaging.
    run("xcrun", "stapler", "validate", app)
    run("syspolicy_check", "distribution", app)


def verify_archive(archive: Path, fingerprint: str) -> None:
    # archive-app runs after DMG creation. Verify the actual upload, including
    # the stapled ticket after tar extraction, without modifying the archive.
    if not archive.is_file() or archive.is_symlink():
        raise SigningError("missing or linked macOS updater archive")
    with tempfile.TemporaryDirectory() as scratch:
        with tarfile.open(archive, "r:gz") as payload:
            payload.extractall(scratch, filter="data")
        verify_app(Path(scratch) / "OpenSUI.app", fingerprint)


def sign_dmg(work: Path, dmg: Path, fingerprint: str) -> None:
    if not dmg.is_file() or dmg.is_symlink():
        raise SigningError("missing or linked macOS disk image")
    run("codesign", "--sign", fingerprint, "--timestamp", "--keychain", work / "signing.keychain-db", dmg)
    submission = run("xcrun", "notarytool", "submit", dmg, "--wait", "--output-format", "json",
                     "--key", work / "AuthKey.p8", "--key-id", required("APPLE_API_KEY"),
                     "--issuer", required("APPLE_API_ISSUER"))
    if json.loads(submission).get("status") != "Accepted":
        raise SigningError("Apple did not accept the DMG for notarization")
    run("xcrun", "stapler", "staple", dmg)
    run("xcrun", "stapler", "validate", dmg)
    verify_signature(dmg, fingerprint)
    run("spctl", "--assess", "--type", "open", "--context", "context:primary-signature", dmg)
    # Check what users actually receive, including the app ticket after ditto/hdiutil.
    with tempfile.TemporaryDirectory() as mount:
        run("hdiutil", "attach", "-readonly", "-nobrowse", "-mountpoint", mount, dmg)
        try:
            verify_app(Path(mount) / "OpenSUI.app", fingerprint)
        finally:
            run("hdiutil", "detach", mount)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phase", choices=["prepare", "verify-app", "sign-dmg", "verify-archive", "cleanup"])
    phase = parser.parse_args().phase
    os.umask(0o077)
    work = Path(required("RUNNER_TEMP")) / "opensui-signing"
    if phase == "cleanup":
        cleanup(work)
        return
    target = required("TARGET", r"(?:aarch64|x86_64)-apple-darwin")
    version = required("RELEASE_VERSION", r"\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?")
    if os.getenv("GITHUB_EVENT_NAME") != "push" or os.getenv("GITHUB_REF") != f"refs/tags/v{version}":
        raise SigningError("native signing requires a matching release tag push")
    fingerprint = required("MACOS_CERTIFICATE_SHA1", r"[0-9A-Fa-f]{40}").upper()
    if phase == "prepare":
        prepare(work, fingerprint)
    elif phase == "verify-app":
        verify_app(Path("apps/desktop/src-tauri/target") / target / "release/bundle/macos/OpenSUI.app",
                   fingerprint)
    elif phase == "verify-archive":
        verify_archive(Path(f"dist/opensui-desktop-v{version}-{target}.app.tar.gz"), fingerprint)
    else:
        sign_dmg(work, Path(f"dist/opensui-desktop-v{version}-{target}.dmg"), fingerprint)


if __name__ == "__main__":
    try:
        main()
    except SigningError as exc:
        sys.exit(f"macOS signing: {exc}")
    except (OSError, binascii.Error, ValueError, AttributeError, tarfile.TarError):
        sys.exit("macOS signing: invalid signing material, tool output or temporary filesystem state")
