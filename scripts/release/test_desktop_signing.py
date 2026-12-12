"""Local release signing regressions. Only disposable test keys and offline tools."""

from __future__ import annotations

import base64
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import textwrap
import unittest
from unittest.mock import patch

import sign_macos

SCRIPTS = Path(__file__).resolve().parent
WORKFLOW = (SCRIPTS.parents[1] / ".github/workflows/release.yml").read_text()
DESKTOP = WORKFLOW.split("\n  build-desktop:\n")[1].split("\n  stage-release:")[0]
PIN = "1A" * 20
TAG = {"GITHUB_EVENT_NAME": "push", "GITHUB_REF": "refs/tags/v0.4.0", "RELEASE_VERSION": "0.4.0"}


def workflow_step(name: str) -> str:
    return DESKTOP.split(f"      - name: {name}\n")[1].split("      - name: ")[0]


def shell_body(name: str) -> str:
    return textwrap.dedent(workflow_step(name).split("run: |\n")[1])


class SigningWorkflowTests(unittest.TestCase):
    def test_secret_scope_and_order(self):
        self.assertIn("github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v')",
                      workflow_step("Select native desktop signing for a release tag"))
        for os_name, secret in (("macOS", "APPLE_"), ("Windows", "WINDOWS_")):
            uses = [step for step in DESKTOP.split("      - name: ") if "secrets." + secret in step]
            self.assertEqual(len(uses), 1)
            self.assertIn("github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v')", uses[0])
            self.assertIn(f"runner.os == '{os_name}' && steps.os-signing.outputs.enabled == 'true'", uses[0])
            self.assertIn(f"always() && runner.os == '{os_name}'", DESKTOP)
            self.assertLess(DESKTOP.index("tauri build --no-bundle"), DESKTOP.index(uses[0]))
            self.assertLess(DESKTOP.index(uses[0]), DESKTOP.index("name: Build Tauri desktop bundles"))
        self.assertLess(DESKTOP.index("sign_macos.py verify-app"), DESKTOP.index("package-desktop-unix.sh"))
        order = ["package-desktop-unix.sh", "sign_macos.py sign-dmg", "sign_macos.py cleanup",
                 "desktop_updater.py archive-app", "sign_macos.py verify-archive", "name: Upload desktop artifacts"]
        self.assertEqual(sorted(order, key=DESKTOP.index), order)
        self.assertIn("if: runner.os != 'Windows' || steps.os-signing.outputs.enabled != 'true'",
                      workflow_step("Build Tauri desktop bundles"))
        self.assertLess(DESKTOP.index("-Phase Prepare"), DESKTOP.index("-Phase Cleanup"))
        self.assertLess(DESKTOP.index("-Phase Cleanup"), DESKTOP.index("-Phase Verify"))
        self.assertLess(DESKTOP.index("-Phase Verify"), DESKTOP.index("Package-DesktopWindows.ps1"))
        self.assertLess(DESKTOP.index("Package-DesktopWindows.ps1"), DESKTOP.index("name: Upload desktop artifacts"))

    def test_updater_key_is_public_at_compile_and_bundle_and_private_only_after_packaging(self):
        tag_gate = "github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v')"
        configure = WORKFLOW.split("name: Resolve signed updater settings")[1].split("      - name: ")[0]
        self.assertIn(tag_gate, configure)
        self.assertIn("OPENSUI_UPDATER_PUBLIC_KEY: ${{ vars.OPENSUI_UPDATER_PUBLIC_KEY }}", configure)
        public = "OPENSUI_UPDATER_PUBLIC_KEY: ${{ needs.build-web-ui.outputs.updater_public_key }}"
        self.assertIn(public, DESKTOP.split("    steps:")[0])
        self.assertEqual(DESKTOP.count("OPENSUI_UPDATER_PUBLIC_KEY: "), 1)
        self.assertLess(DESKTOP.index("Missing desktop updater public key"), DESKTOP.index("tauri build --no-bundle"))
        stage = WORKFLOW.split("\n  stage-release:\n")[1].split("\n  test-install-linux:\n")[0]
        self.assertIn("      - build-desktop", stage)
        self.assertIn(public, stage)
        signer = [step for step in WORKFLOW.split("      - name: ") if "secrets.TAURI_" in step]
        self.assertEqual(len(signer), 1)
        self.assertIn(tag_gate + " && env.INCLUDE_UPDATER == 'true'", signer[0])
        self.assertIn("secrets.TAURI_SIGNING_PRIVATE_KEY }}", signer[0])
        self.assertIn("secrets.TAURI_SIGNING_PRIVATE_KEY_PASSWORD }}", signer[0])
        self.assertIn("run: python3 scripts/release/desktop_updater.py sign", signer[0])
        self.assertLess(stage.index("pnpm --dir apps/desktop install"), stage.index(signer[0]))
        self.assertLess(stage.index(signer[0]), stage.index("validate_release_assets.py"))
        self.assertNotIn("TAURI_SIGNING_PRIVATE_KEY", WORKFLOW.replace(signer[0], ""))

    def test_platform_switches(self):
        selector = shell_body("Select native desktop signing for a release tag")
        with tempfile.TemporaryDirectory() as tmp:
            output = Path(tmp) / "output"
            for runner, switch, expected in (("Windows", "", "false"), ("Windows", "true", "true"),
                                             ("macOS", "true", "true"), ("Windows", "yes", None)):
                output.write_text("")
                env = {"RUNNER_OS": runner, "ENABLE_WINDOWS_SIGNING": "false",
                       "ENABLE_MACOS_SIGNING": "false", "GITHUB_OUTPUT": str(output)}
                env[f"ENABLE_{runner.upper()}_SIGNING"] = switch
                result = subprocess.run(["bash", "-eu", "-c", selector], env=env, capture_output=True)
                self.assertEqual(result.returncode == 0, expected is not None)
                self.assertEqual(output.read_text(), "" if expected is None else f"enabled={expected}\n")

    def test_unsigned_build_and_signed_bundle_commands(self):
        script = shell_body("Build Tauri desktop bundles")
        compile_only = workflow_step("Compile desktop before importing signing credentials").split("run: ")[1]
        validate = shell_body("Validate desktop configuration")
        with tempfile.TemporaryDirectory() as tmp:
            pnpm = Path(tmp) / "pnpm"
            pnpm.write_text('#!/bin/sh\ntest "$OPENSUI_UPDATER_PUBLIC_KEY" = "$EXPECTED_KEY" || exit 1\n'
                            'printf "%s\\n" "$@" "$APPLE_API_KEY_PATH"\n')
            pnpm.chmod(0o755)
            base = {"PATH": f"{tmp}:{os.defpath}", "TARGET": "test", "BUNDLES": "test"}
            missing = subprocess.run(["bash", "-eu", "-c", validate], env=dict(base, INCLUDE_UPDATER="true"),
                                     capture_output=True)
            self.assertNotEqual(missing.returncode, 0)
            self.assertIn(b"Missing desktop updater public key", missing.stderr)
            for runner, enabled in (("Linux", ""), ("macOS", "false"), ("Windows", ""), ("macOS", "true")):
                key = "pinned-public-key" if enabled != "false" else ""
                env = {**base, "OS_SIGNING": enabled, "RUNNER_OS": runner, "RUNNER_TEMP": "/temp dir",
                       "INCLUDE_UPDATER": "true" if key else "false",
                       "OPENSUI_UPDATER_PUBLIC_KEY": key, "EXPECTED_KEY": key,
                       "MACOS_KEY_ID": "id", "MACOS_ISSUER": "issuer"}
                subprocess.run(["bash", "-eu", "-c", validate], env=env, capture_output=True, check=True)
                if enabled == "true":
                    subprocess.run(["bash", "-eu", "-c", compile_only], env=env, capture_output=True, check=True)
                output = subprocess.check_output(["bash", "-eu", "-c", script], env=env, text=True)
                args = output.splitlines()
                signed = enabled == "true"
                self.assertEqual(args[4], "bundle" if signed else "build")
                self.assertIn("src-tauri/tauri.sidecar.conf.json", args)
                self.assertEqual("/temp dir/opensui-signing/tauri.signing.json" in args, signed)
                self.assertEqual(bool(args[-1]), signed and runner == "macOS")


class MacSigningTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.work = self.root / "opensui-signing"
        self.secret = "TEST-password-$-do-not-log"
        env = dict(TAG, RUNNER_TEMP=tmp.name, TARGET="aarch64-apple-darwin", MACOS_CERTIFICATE_SHA1=PIN,
                   APPLE_CERTIFICATE_PASSWORD=self.secret, APPLE_CERTIFICATE="bW9jaw==",
                   APPLE_API_KEY_BASE64=base64.b64encode(b"-----BEGIN PRIVATE KEY-----\nfake").decode(),
                   APPLE_API_KEY="A" * 10, APPLE_API_ISSUER="aaaaaaaa-1111-2222-3333-aaaaaaaaaaaa")
        environ = patch.dict(os.environ, env, clear=True)
        environ.start()
        self.addCleanup(environ.stop)
        mock_run = patch.object(sign_macos.subprocess, "run", side_effect=self.fake_tool)
        mock_run.start()
        self.addCleanup(mock_run.stop)
        self.commands = []
        self.failure = None
        self.notary_status = "Accepted"
        self.identity = PIN

    @staticmethod
    def make_app(app):
        bin_dir = app / "Contents/MacOS"
        bin_dir.mkdir(parents=True)
        for name in ("opensui", "opensui-desktop"):
            (bin_dir / name).write_bytes(b"mock")

    def fake_tool(self, args, **kwargs):
        command = list(map(str, args))
        self.commands.append(command)
        self.assertNotIn(self.secret, command)
        self.assertNotIn("APPLE_CERTIFICATE_PASSWORD", os.environ)
        self.assertNotIn("APPLE_API_KEY_BASE64", os.environ)
        output = b""
        if command[:2] == ["security", "create-keychain"]:
            Path(command[-1]).touch()
        elif command[:2] == ["security", "find-identity"]:
            output = f'1) {self.identity} "Developer ID Application: Mock (0123456789)"'.encode()
        elif command[:2] == ["security", "list-keychains"] and "-s" not in command:
            output = b'    "/Users/Mock User/login.keychain-db"\n'
        elif command[:2] == ["openssl", "pkcs12"]:
            self.assertEqual(kwargs["input"], (self.secret + "\n").encode())
        elif command[:3] == ["xcrun", "notarytool", "submit"]:
            output = json.dumps({"status": self.notary_status}).encode()
        elif command[:2] == ["hdiutil", "attach"]:
            self.make_app(Path(command[-2]) / "OpenSUI.app")
        rc = int(self.failure is not None and self.failure in command)
        return subprocess.CompletedProcess(command, rc, output, self.secret.encode())

    def test_rejects_dispatch_and_incomplete_credentials_before_tools(self):
        for key, value in (("GITHUB_EVENT_NAME", "workflow_dispatch"), ("GITHUB_REF", "refs/tags/v0.4.1"),
                           ("APPLE_API_ISSUER", ""), ("APPLE_API_KEY", ""), ("MACOS_CERTIFICATE_SHA1", "-"),
                           ("APPLE_CERTIFICATE_PASSWORD", ""), ("APPLE_CERTIFICATE", ""), ("APPLE_API_KEY_BASE64", "")):
            with self.subTest(key=key), patch.dict(os.environ, {key: value}), patch.object(sys, "argv", ["", "prepare"]):
                previous = os.umask(0o077)
                try:
                    with self.assertRaises(sign_macos.SigningError):
                        sign_macos.main()
                finally:
                    os.umask(previous)
                self.assertFalse(self.commands)

    def test_prepare_cleanup_and_unexpected_identity(self):
        self.identity = "B" * 40
        with self.assertRaisesRegex(sign_macos.SigningError, "Developer ID"):
            sign_macos.prepare(self.work, PIN)
        sign_macos.cleanup(self.work)
        self.assertFalse(self.work.exists())
        self.assertIn(["security", "list-keychains", "-d", "user", "-s", "/Users/Mock User/login.keychain-db"],
                      self.commands)
        self.assertEqual(self.commands[-1][:2], ["security", "delete-keychain"])

    def test_invalid_nested_signature_or_app_ticket_blocks_release(self):
        sign_macos.prepare(self.work, PIN)
        config = json.loads((self.work / "tauri.signing.json").read_text())
        self.assertEqual(config["bundle"]["macOS"], {"hardenedRuntime": True, "signingIdentity": PIN})
        app = self.root / "OpenSUI.app"
        self.make_app(app)
        for failure in (str(app / "Contents/MacOS/opensui"), str(app / "Contents/MacOS/opensui-desktop"),
                        "validate", "syspolicy_check"):
            self.failure = failure
            with self.subTest(failure=failure), self.assertRaises(sign_macos.SigningError) as error:
                sign_macos.verify_app(app, PIN)
            self.assertNotIn(self.secret, str(error.exception))
        self.assertTrue(all(PIN in cmd[-2] for cmd in self.commands if "-R" in cmd))

    def test_verifies_archived_app_without_rewriting_it(self):
        app = self.root / "OpenSUI.app"
        self.make_app(app)
        archive = self.root / "opensui-desktop-v0.4.0-aarch64-apple-darwin.app.tar.gz"
        with self.assertRaises(sign_macos.SigningError):
            sign_macos.verify_archive(archive, PIN)
        with tarfile.open(archive, "w:gz") as payload:
            payload.add(app, arcname=app.name)
        original = archive.read_bytes()
        sign_macos.prepare(self.work, PIN)
        sign_macos.cleanup(self.work)
        sign_macos.verify_archive(archive, PIN)
        checks = [cmd[-1] for cmd in self.commands if cmd[:3] == ["xcrun", "stapler", "validate"]]
        self.assertEqual(len(checks), 1)
        self.assertNotEqual(checks[0], str(app))
        self.failure = "validate"
        with self.assertRaises(sign_macos.SigningError):
            sign_macos.verify_archive(archive, PIN)
        self.assertEqual(archive.read_bytes(), original)

    def test_dmg_notary_status_staple_validation_and_nested_checks(self):
        sign_macos.prepare(self.work, PIN)
        dmg = self.root / "test.dmg"
        dmg.touch()
        self.notary_status = "Invalid"
        with self.assertRaisesRegex(sign_macos.SigningError, "accept"):
            sign_macos.sign_dmg(self.work, dmg, PIN)
        self.assertFalse(any("staple" in cmd for cmd in self.commands))
        self.notary_status = "Accepted"
        for failure in ("staple", "validate", "spctl", "syspolicy_check"):
            self.failure = failure
            with self.subTest(failure=failure), self.assertRaises(sign_macos.SigningError):
                sign_macos.sign_dmg(self.work, dmg, PIN)
        self.assertEqual(self.commands[-1][:2], ["hdiutil", "detach"])
        self.failure = None
        sign_macos.sign_dmg(self.work, dmg, PIN)
        sign_macos.cleanup(self.work)
        self.assertFalse(self.work.exists())


@unittest.skipUnless(os.name == "posix" and shutil.which("pwsh"), "needs PowerShell 7 and POSIX test stubs")
class WindowsSigningTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        target = "x86_64-pc-windows-msvc"
        self.env = dict(TAG, PATH=f"{tmp.name}:{os.environ['PATH']}", HOME=tmp.name, RUNNER_TEMP=tmp.name, TARGET=target,
                        BUNDLES="nsis", SIGNING_HELPER=str(SCRIPTS / "WindowsSigning.ps1"),
                        ProgramFiles=tmp.name, FAIL="none", WINDOWS_CERTIFICATE_SHA1=PIN, POWERSHELL_TELEMETRY_OPTOUT="1")
        self.env["ProgramFiles(x86)"] = tmp.name
        # The mock executables below aren't signed PEs. Stub just the embedded
        # bag reader here and test it with real PKCS#7 in the offline fixture.
        self.script = self.root / "Sign-DesktopWindows.ps1"
        shutil.copy(SCRIPTS / self.script.name, self.script)
        self.helper = self.root / "WindowsSigning.ps1"
        self.helper.write_text("""
            . $env:SIGNING_HELPER
            function Assert-EmbeddedSigningChain($Path, $Signer) {
                if ($env:FAIL -eq "chain-$(Split-Path -Leaf $Path)") { throw 'Incomplete chain' }
            }
        """)
        tauri = self.root / "apps/desktop/src-tauri"
        self.release = tauri / "target" / target / "release"
        self.setup = self.release / "bundle/nsis/mock-setup.exe"
        self.setup.parent.mkdir(parents=True)
        self.setup.write_bytes(b"updater-signed-installer")
        header = bytearray(128)
        header[:2] = b"MZ"
        header[0x3c] = 0x40
        header[0x40:0x46] = b"PE\0\0\x64\x86"
        (self.release / "opensui-desktop.exe").write_bytes(header + b"host")
        self.staged = tauri / "binaries" / f"opensui-{target}.exe"
        self.staged.parent.mkdir()
        self.staged.write_bytes(header + b"mock-signed-sidecar")
        (self.release / "opensui.exe").write_bytes(self.staged.read_bytes())
        (self.root / "nsis-sidecar").write_bytes(self.staged.read_bytes())
        for path, body in (
            ("Windows Kits/10/bin/10.0.1/x64/signtool.exe", """
                set -eu
                test -z "${WINDOWS_CERTIFICATE-}${WINDOWS_CERTIFICATE_PASSWORD-}"
                if [ "$1" = sign ]; then
                    test "$*" = "sign /fd SHA256 /sha1 $WINDOWS_CERTIFICATE_SHA1 /tr http://timestamp.digicert.com /td SHA256 apps/desktop/src-tauri/binaries/opensui-$TARGET.exe"
                    printf signed >> "${10}"
                    test "$FAIL" != sign
                else
                    test "$1 $2 $3 $4 $5" = 'verify /q /pa /all /tw'
                    test "$FAIL" != signtool
                fi
            """),
            ("pnpm", """
                set -eu
                test -z "${WINDOWS_CERTIFICATE-}${WINDOWS_CERTIFICATE_PASSWORD-}"
                test "$OPENSUI_UPDATER_PUBLIC_KEY" = pinned-public-key
                printf '%s\\n' "$@" > pnpm-args
                cp "${13}" captured-config.json
                test "$FAIL" != bundle
            """),
            ("7-Zip/7z.exe", """
                set -eu
                test "$1" = x
                output=${4#-o}
                printf mock-host > "$output/opensui-desktop.exe"
                if [ "$FAIL" != missing ]; then
                    cp nsis-sidecar "$output/opensui.exe"
                fi
                if [ "$FAIL" = hash ]; then printf different > "$output/opensui.exe"; fi
            """),
        ):
            tool = self.root / path
            tool.parent.mkdir(parents=True, exist_ok=True)
            tool.write_text("#!/bin/sh\n" + textwrap.dedent(body) + "\n")
            tool.chmod(0o755)

    def execute(self, phase, **overrides):
        # The production script selects the installer, checks the publisher,
        # timestamp and sidecar hash, and cleans up.
        command = """
        function Get-AuthenticodeSignature([string]$LiteralPath) {
            $name = Split-Path -Leaf $LiteralPath
            $pin = if ($name -eq $env:FAIL) { 'wrong' } else { $env:WINDOWS_CERTIFICATE_SHA1 }
            $time = if ($env:FAIL -ne 'timestamp') { 'mock timestamp' }
            [pscustomobject]@{
                Status = 'Valid'
                SignatureType = 'Authenticode'
                SignerCertificate = @{ Thumbprint = $pin }
                TimeStamperCertificate = $time
            }
        }
        & $env:SCRIPT -Phase $env:PHASE
        """
        env = dict(self.env, SCRIPT=str(self.script), PHASE=phase)
        env.update(overrides)
        return subprocess.run(["pwsh", "-NoProfile", "-NonInteractive", "-Command", command], cwd=self.root,
                              capture_output=True, text=True, env=env, timeout=30)

    def test_offline_pfx_chain_ownership_and_cleanup(self):
        result = subprocess.run(["pwsh", "-NoProfile", "-NonInteractive", "-File",
                                 SCRIPTS / "Test-DesktopWindowsSigning.ps1"],
                                cwd=self.root, env=self.env, capture_output=True, text=True, timeout=60)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_sign_and_bundle_while_identity_is_available(self):
        with self.helper.open("a") as helper:
            helper.write("""
                function Import-SigningIdentity {
                    $env:WINDOWS_CERTIFICATE = $null
                    $env:WINDOWS_CERTIFICATE_PASSWORD = $null
                    [IO.MemoryStream]::new()
                }
            """)
        for failure in ("none", "sign", "bundle"):
            with self.subTest(failure=failure):
                result = self.execute("Prepare", FAIL=failure, OPENSUI_UPDATER_PUBLIC_KEY="pinned-public-key",
                                      WINDOWS_CERTIFICATE="stub",
                                      WINDOWS_CERTIFICATE_PASSWORD="stub")
                self.assertEqual(result.returncode == 0, failure == "none", result.stderr)
                self.assertFalse((self.root / "opensui-signing").exists())
                if failure == "sign":
                    self.assertIn("Signing the Windows sidecar failed", result.stderr)
                    (self.release / "opensui.exe").write_bytes(self.staged.read_bytes())
                else:
                    self.assertEqual((self.release / "opensui.exe").read_bytes(), self.staged.read_bytes())
                    if failure == "bundle":
                        self.assertIn("Building the signed Windows bundle failed", result.stderr)
        self.assertEqual((self.root / "pnpm-args").read_text().splitlines(), [
            "--dir", "apps/desktop", "exec", "tauri", "bundle", "--bundles", "nsis", "--target", self.env["TARGET"],
            "--config", "src-tauri/tauri.sidecar.conf.json", "--config", str(self.root / "opensui-signing/tauri.signing.json"),
        ])
        self.assertEqual(json.loads((self.root / "captured-config.json").read_text())["bundle"]["windows"], {
            "certificateThumbprint": PIN, "digestAlgorithm": "sha256",
            "timestampUrl": "http://timestamp.digicert.com", "tsp": True,
        })

    def test_rejects_missing_or_invalid_credentials_and_mismatched_copy(self):
        fake_secret = "mock-PFX-do-not-log!"
        for changes, message in (({"GITHUB_EVENT_NAME": "workflow_dispatch"}, "matching release tag"),
                                 ({"WINDOWS_CERTIFICATE_SHA1": ""}, "Invalid WINDOWS_CERTIFICATE_SHA1"),
                                 ({}, "WINDOWS_CERTIFICATE_PASSWORD"),
                                 ({"WINDOWS_CERTIFICATE": fake_secret, "WINDOWS_CERTIFICATE_PASSWORD": fake_secret},
                                  "Cannot import")):
            with self.subTest(message=message):
                result = self.execute("Prepare", **changes)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(message, result.stderr)
                self.assertNotIn(fake_secret, result.stdout + result.stderr)
        (self.release / "opensui.exe").write_bytes(b"different")
        self.assertIn("does not match", self.execute("Prepare").stderr)
        self.assertEqual(self.execute("Cleanup").returncode, 0)

    def test_rejects_wrong_signer_timestamp_missing_or_changed_payload(self):
        work = self.root / "opensui-signing"
        work.mkdir()
        self.assertIn("cleanup must complete", self.execute("Verify").stderr)
        work.rmdir()
        result = self.execute("Verify")
        self.assertEqual(result.returncode, 0, result.stderr)
        for failure in ("mock-setup.exe", "opensui-desktop.exe", "opensui.exe",
                        "chain-mock-setup.exe", "chain-opensui-desktop.exe", "chain-opensui.exe",
                        "timestamp", "signtool", "missing", "hash"):
            with self.subTest(failure=failure):
                result = self.execute("Verify", FAIL=failure)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(list(self.root.glob("opensui-nsis-*")), [])
        self.assertEqual(self.setup.read_bytes(), b"updater-signed-installer")

    def test_canonical_package_is_the_verified_installer_byte_for_byte(self):
        result = self.execute("Verify")
        self.assertEqual(result.returncode, 0, result.stderr)
        env = dict(self.env, SCRIPT=str(SCRIPTS / "Package-DesktopWindows.ps1"),
                   NSIS=str(self.setup.parent), SIDECAR=str(self.staged))
        command = """
        function Copy-Item($LiteralPath, $Destination, [switch]$Force) {
            [IO.File]::Copy($LiteralPath, $Destination, $true)
            if ($env:FAIL -eq 'copy') { [IO.File]::AppendAllText($Destination, 'changed') }
        }
        & $env:SCRIPT -BundleDir $env:NSIS -Target $env:TARGET -Version $env:RELEASE_VERSION -DistDir dist -SidecarPath $env:SIDECAR
        """
        for failure in ("none", "copy"):
            result = subprocess.run(["pwsh", "-NoProfile", "-NonInteractive", "-Command", command],
                                    cwd=self.root, env=dict(env, FAIL=failure), capture_output=True, text=True)
            if failure == "none":
                self.assertEqual(result.returncode, 0, result.stderr)
                name = f"opensui-desktop-v{env['RELEASE_VERSION']}-{env['TARGET']}-setup.exe"
                self.assertEqual((self.root / "dist" / name).read_bytes(), self.setup.read_bytes())
            else:
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("differs from the verified NSIS", result.stderr)


if __name__ == "__main__":
    unittest.main()
