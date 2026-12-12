"""Exercise the PowerShell installer with a local archive and a harmless CLI stand-in."""

import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
import zipfile

INSTALLER = Path(__file__).resolve().parents[1] / "install.ps1"
POWERSHELL = shutil.which("pwsh") or shutil.which("powershell")
COMPILER = shutil.which("cl" if os.name == "nt" else "cc")
ARCHIVE = "opensui-v0.3.0-x86_64-pc-windows-msvc.zip"

# Use a real child process to exercise exit codes, executable selection and both
# private output streams. Like v0.3.0, the unsupported build accepts --help.
CLI = r"""
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
int main(int argc, char **argv) {
    FILE *log = fopen(getenv("CALLS"), "a");
    if (!log) return 2;
    fprintf(log, "%s", argv[0]);
    for (int i = 1; i < argc; ++i) fprintf(log, "|%s", argv[i]);
    fprintf(log, "\n");
    fclose(log);
    if (argc == 3 && !strcmp(argv[1], "init") && !strcmp(argv[2], "--no-next-steps"))
        return 0;
    if (argc != 4 || strcmp(argv[1], "service") || strcmp(argv[2], "install")) return 2;
    if (!strcmp(argv[3], "--help")) return 0;
    if (!strcmp(argv[3], "--print-unit")) {
        puts("private-preview-output");
        fputs("private-diagnostic-output\n", stderr);
    } else if (strcmp(argv[3], "--start")) return 2;
    return getenv("SUPPORTED") ? 0 : 1;
}
"""

# Load the actual installer with its own parameter binding. Stub only the
# network and build steps, keeping the hash check, extraction and install.
HARNESS = r"""
. $env:INSTALLER -DetectOnly -Mode cli -Version '' -Prefix "$PWD/prefix" -NoModifyPath @args | Out-Null
$DetectOnly = $false
function Invoke-SecureDownload {
    param($Uri, $OutFile, $AllowLoopbackHttp)
    Add-Content -LiteralPath "$PWD/downloads" -Value $Uri
    Copy-Item -LiteralPath (Split-Path -Leaf $Uri) -Destination $OutFile
}
function Build-OpenSUIFromSource {
    Add-Content -LiteralPath "$PWD/builds" -Value 'build'
    return (Join-Path $PWD 'opensui.exe')
}
if ([Environment]::OSVersion.Platform -eq 'Unix') {
    # File.Create on Unix strips executable bits from the Windows zip.
    $extract = (Get-Command Expand-ZipArchiveSafely).ScriptBlock
    function Expand-ZipArchiveSafely {
        param($ZipPath, $Destination)
        & $extract -ZipPath $ZipPath -Destination $Destination
        & chmod u+x (Join-Path $Destination 'opensui.exe')
    }
}
try {
    Invoke-OpenSUIInstall
} catch {
    Write-Failure $_.Exception.Message
    exit 1
}
"""


@unittest.skipUnless(POWERSHELL and COMPILER, "requires PowerShell and cc or MSVC cl")
class WindowsInstallerTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="opensui test ")
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.installed = self.root / "prefix" / "opensui.exe"
        self.installed.parent.mkdir()
        self.installed.write_bytes(b"previous install")
        (self.root / "fixture.c").write_text(CLI)
        command = (
            ["/nologo", "fixture.c", "/Fe:opensui.exe"] if os.name == "nt"
            else ["fixture.c", "-o", "opensui.exe"]
        )
        subprocess.run([COMPILER, *command], cwd=self.root, check=True, capture_output=True)
        (self.root / "test.ps1").write_text(HARNESS)
        with zipfile.ZipFile(self.root / ARCHIVE, "w") as archive:
            archive.write(self.root / "opensui.exe", "opensui.exe")
        digest = hashlib.sha256((self.root / ARCHIVE).read_bytes()).hexdigest()
        (self.root / "SHA256SUMS.txt").write_text(f"{digest}  {ARCHIVE}\n")

    def install(self, *flags, supported=False, success=True):
        calls = self.root / "calls"
        calls.unlink(missing_ok=True)
        env = dict(
            os.environ, PROCESSOR_ARCHITEW6432="AMD64", INSTALLER=str(INSTALLER),
            OPENSUI_INSTALL_BASE_URL="http://127.0.0.1:1",
            OPENSUI_DATA_DIR=str(self.root / "data"), CALLS=str(calls),
            TMPDIR=str(self.root), TEMP=str(self.root), TMP=str(self.root),
        )
        env.pop("SUPPORTED", None)
        if supported:
            env["SUPPORTED"] = "1"
        result = subprocess.run(
            [POWERSHELL, "-NoProfile", "-NonInteractive", "-File", "test.ps1", *flags],
            env=env, cwd=self.root, capture_output=True, text=True, timeout=30,
        )
        output = result.stdout + result.stderr
        self.assertNotIn("private-", output)
        self.assertEqual(result.returncode == 0, success, output)
        self.calls = [line.split("|") for line in calls.read_text().splitlines()] if calls.exists() else []
        return output

    def test_unsupported_release_preserves_installation(self):
        output = self.install("-Service", success=False)
        self.assertIn("Cannot use -Service with OpenSUI v0.3.0", output)
        self.assertIn("-FromSource", output)
        self.assertIn("opensui serve", output)
        self.assertEqual(self.installed.read_bytes(), b"previous install")
        self.assertEqual([call[1:] for call in self.calls], [["service", "install", "--print-unit"]])
        self.assertEqual(Path(self.calls[0][0]).parent.name, "extract")
        self.assertFalse((self.root / "builds").exists())

    def test_supported_release_probes_then_initializes_and_starts_installed_binary(self):
        output = self.install("-Service", supported=True)
        self.assertIn("opensui service status", output)
        self.assertEqual(Path(self.calls[0][0]).parent.name, "extract")
        self.assertEqual(self.calls[0][1:], ["service", "install", "--print-unit"])
        self.assertEqual(self.calls[1:], [
            [str(self.installed), "init", "--no-next-steps"],
            [str(self.installed), "service", "install", "--start"],
        ])

    def test_unsupported_source_stops_before_install(self):
        self.install("-FromSource", "-Service", success=False)
        self.assertEqual(self.calls, [[str(self.root / "opensui.exe"), "service", "install", "--print-unit"]])
        self.assertEqual(self.installed.read_bytes(), b"previous install")
        self.assertFalse((self.root / "downloads").exists())

    def test_supported_source_uses_build_before_installed_binary(self):
        self.install("-FromSource", "-Service", supported=True)
        self.assertEqual(self.calls, [
            [str(self.root / "opensui.exe"), "service", "install", "--print-unit"],
            [str(self.installed), "init", "--no-next-steps"],
            [str(self.installed), "service", "install", "--start"],
        ])
        self.assertFalse((self.root / "downloads").exists())

    def test_failed_launch_does_not_create_install_directory(self):
        self.installed.unlink()
        self.installed.parent.rmdir()
        (self.root / "opensui.exe").write_bytes(b"invalid executable")
        output = self.install("-FromSource", "-Service", success=False)
        self.assertIn("Cannot use -Service", output)
        self.assertFalse(self.installed.parent.exists())
        self.assertEqual(self.calls, [])

    def test_default_and_no_service_skip_probe_and_service_advice(self):
        for flags in [(), ("-NoService",)]:
            with self.subTest(flags=flags):
                output = self.install(*flags)
                self.assertEqual(self.calls, [[str(self.installed), "init", "--no-next-steps"]])
                self.assertIn("opensui serve", output)
                self.assertNotIn("opensui service", output)

    def test_bad_checksum_never_runs_binary(self):
        (self.root / ARCHIVE).write_bytes(b"modified")
        output = self.install("-Service", success=False)
        self.assertIn("checksum mismatch", output)
        self.assertEqual(self.calls, [])
        self.assertEqual(self.installed.read_bytes(), b"previous install")

    def test_service_dry_run_never_fetches_builds_or_probes(self):
        for flags in [(), ("-FromSource",)]:
            with self.subTest(flags=flags):
                output = self.install("-Service", "-DryRun", *flags)
                self.assertIn("INSTALL_LOGON_TASK=true", output)
                self.assertIn("service install --start", output)
                self.assertFalse((self.root / "downloads").exists())
                self.assertFalse((self.root / "builds").exists())
                self.assertEqual(self.calls, [])
                self.assertEqual(self.installed.read_bytes(), b"previous install")


if __name__ == "__main__":
    unittest.main()
