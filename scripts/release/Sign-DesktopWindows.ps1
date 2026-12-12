#requires -Version 7.1
using namespace System.Security.Cryptography.X509Certificates

[CmdletBinding()]
param([Parameter(Mandatory)][ValidateSet('Prepare', 'Verify', 'Cleanup')][string]$Phase)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Import-SigningIdentity {
    if ([string]::IsNullOrWhiteSpace($env:WINDOWS_CERTIFICATE) -or
        [string]::IsNullOrWhiteSpace($env:WINDOWS_CERTIFICATE_PASSWORD)) {
        throw 'WINDOWS_CERTIFICATE and WINDOWS_CERTIFICATE_PASSWORD are required'
    }
    try {
        # Check the identity in memory before persisting a key. Never write the PFX
        # to disk, pass a password to SignTool or run tools with these secrets set.
        $pfx = [Convert]::FromBase64String($env:WINDOWS_CERTIFICATE)
        $password = $env:WINDOWS_CERTIFICATE_PASSWORD
        $env:WINDOWS_CERTIFICATE = $null
        $env:WINDOWS_CERTIFICATE_PASSWORD = $null
        $preview = [X509Certificate2Collection]::new()
        try {
            $preview.Import($pfx, $password, [X509KeyStorageFlags]::EphemeralKeySet)
            $identities = @($preview | Where-Object HasPrivateKey)
            if ($identities.Count -ne 1 -or $identities[0].Thumbprint -ne $thumbprint) {
                throw 'Unexpected signing identity'
            }
        } finally {
            foreach ($item in $preview) { $item.Dispose() }
        }
        if (Test-Path -LiteralPath $certPath) { throw 'Certificate already installed' }
        # Mark ownership only after ruling out deletion of a pre-existing certificate.
        New-Item -ItemType Directory -Path $work | Out-Null
        Set-Content -LiteralPath $marker -Value $thumbprint -NoNewline
        $store = [X509Store]::new('My', [StoreLocation]::CurrentUser)
        $store.Open([OpenFlags]::ReadWrite)
        try {
            $flags = [X509KeyStorageFlags]::UserKeySet -bor [X509KeyStorageFlags]::PersistKeySet
            $certificate = [X509Certificate2]::new($pfx, $password, $flags)
            try { $store.Add($certificate) } finally { $certificate.Dispose() }
        } finally {
            $store.Dispose()
        }
    } catch {
        throw 'Cannot import the expected signing certificate. Check the PFX, password, thumbprint and CurrentUser store.'
    }
}

function Assert-Authenticode {
    param([string]$Path)
    $file = Get-Item -LiteralPath $Path
    if ($file.PSIsContainer -or $file.LinkType) { throw 'Expected a regular signed executable' }
    & $signTool verify /q /pa /all /tw $file.FullName
    if ($LASTEXITCODE -ne 0) { throw "SignTool verification failed for $($file.Name)" }
    $signature = Get-AuthenticodeSignature -LiteralPath $file.FullName
    if ($signature.Status -ne 'Valid' -or $signature.SignatureType -ne 'Authenticode' -or
        $signature.SignerCertificate.Thumbprint -ne $thumbprint -or
        $null -eq $signature.TimeStamperCertificate) {
        throw "Invalid, unexpected or untimestamped Authenticode signature on $($file.Name)"
    }
}

function Assert-SameSidecar {
    param([string]$Path)
    if ((Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -ne
        (Get-FileHash -LiteralPath $staged -Algorithm SHA256).Hash) {
        throw 'Windows payload does not match the staged opensui sidecar'
    }
}

$work = Join-Path $env:RUNNER_TEMP 'opensui-signing'
$marker = Join-Path $work 'imported'
$thumbprint = $env:WINDOWS_CERTIFICATE_SHA1
if ($thumbprint -notmatch '\A[0-9a-fA-F]{40}\z') { throw 'Invalid WINDOWS_CERTIFICATE_SHA1' }
$certPath = "Cert:\CurrentUser\My\$thumbprint"
if ($Phase -eq 'Cleanup') {
    if (Test-Path -LiteralPath $marker) {
        if ((Get-Content -LiteralPath $marker -Raw) -ne $thumbprint) { throw 'Unexpected certificate marker' }
        if (Test-Path -LiteralPath $certPath) {
            Remove-Item -Path $certPath -DeleteKey -Confirm:$false
            if (Test-Path -LiteralPath $certPath) { throw 'Signing certificate cleanup failed' }
        }
        Remove-Item -LiteralPath $work -Recurse -Force
    }
    return
}

if ($env:GITHUB_EVENT_NAME -cne 'push' -or $env:RELEASE_VERSION -cnotmatch '\A\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?\z' -or
    $env:GITHUB_REF -cne "refs/tags/v$($env:RELEASE_VERSION)" -or $env:TARGET -cne 'x86_64-pc-windows-msvc') {
    throw 'Native signing requires a matching release tag push and Windows target'
}
$release = "apps/desktop/src-tauri/target/$($env:TARGET)/release"
$staged = "apps/desktop/src-tauri/binaries/opensui-$($env:TARGET).exe"
$sdk = Join-Path ([Environment]::GetEnvironmentVariable('ProgramFiles(x86)')) 'Windows Kits/10/bin'
$signTool = Get-ChildItem -Path "$sdk/*/x64/signtool.exe" -File |
    Sort-Object FullName -Descending | Select-Object -First 1 -ExpandProperty FullName
if (-not $signTool) { throw 'Missing Windows SDK x64 SignTool' }

if ($Phase -eq 'Prepare') {
    $buildCopy = Join-Path $release 'opensui.exe'
    Assert-SameSidecar $buildCopy
    Import-SigningIdentity
    $timestamp = 'http://timestamp.digicert.com'
    & $signTool sign /fd SHA256 /sha1 $thumbprint /tr $timestamp /td SHA256 $staged
    if ($LASTEXITCODE -ne 0) { throw 'Signing the Windows sidecar failed' }
    Assert-Authenticode $staged
    # NSIS reads the target-suffixed staged file. Keep tauri-build's separate copy
    # byte-identical for Package-DesktopWindows.ps1, including the new signature.
    Copy-Item -LiteralPath $staged -Destination $buildCopy -Force
    $windows = @{
        certificateThumbprint = $thumbprint
        digestAlgorithm = 'sha256'
        timestampUrl = $timestamp
        tsp = $true
    }
    @{ bundle = @{ windows = $windows } } | ConvertTo-Json -Depth 4 |
        Set-Content -LiteralPath (Join-Path $work 'tauri.signing.json') -Encoding utf8NoBOM
    return
}

# Tauri restores the unsigned host in target/release after creating NSIS. Inspect
# the signed installer itself and extract only the two installed binaries, without
# executing the installer or modifying the bytes that Tauri signed for updates.
$setups = @(Get-ChildItem -LiteralPath "$release/bundle/nsis" -File -Filter '*-setup.exe')
if ($setups.Count -ne 1) { throw 'Expected one NSIS setup executable' }
$installer = $setups[0].FullName
Assert-Authenticode $installer
$payload = Join-Path $env:RUNNER_TEMP ('opensui-nsis-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $payload | Out-Null
try {
    & (Join-Path $env:ProgramFiles '7-Zip/7z.exe') x -y -tNsis "-o$payload" $installer opensui-desktop.exe opensui.exe
    if ($LASTEXITCODE -ne 0) { throw 'Could not extract NSIS payload' }
    Assert-Authenticode (Join-Path $payload 'opensui-desktop.exe')
    Assert-Authenticode (Join-Path $payload 'opensui.exe')
    Assert-SameSidecar (Join-Path $payload 'opensui.exe')
} finally {
    Remove-Item -LiteralPath $payload -Recurse -Force
}
