#requires -Version 7.5
using namespace System.Security.Cryptography
using namespace System.Security.Cryptography.X509Certificates

# Offline test. Never open a named Windows store, persist a key or call a signing service.
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/WindowsSigning.ps1"

function Assert-True([bool]$Value, [string]$Message) {
    if (!$Value) { throw $Message }
}

function Assert-Fails([scriptblock]$Action, [string]$Expected) {
    try { & $Action } catch {
        if ($_.Exception.Message -notlike "*$Expected*") { throw }
        return
    }
    throw "Expected failure containing '$Expected'"
}

function New-TestCertificate([string]$Name, [X509Certificate2]$Issuer, [string]$Usage) {
    $rsa = [RSA]::Create(2048)
    try {
        $request = [CertificateRequest]::new("CN=$Name", $rsa, [HashAlgorithmName]::SHA256, [RSASignaturePadding]::Pkcs1)
        $request.CertificateExtensions.Add([X509BasicConstraintsExtension]::new(!$Usage, $false, 0, $true))
        if ($Usage) {
            $request.CertificateExtensions.Add([X509KeyUsageExtension]::new([X509KeyUsageFlags]::DigitalSignature, $true))
            $oids = [OidCollection]::new()
            [void]$oids.Add([Oid]::new($Usage))
            $request.CertificateExtensions.Add([X509EnhancedKeyUsageExtension]::new($oids, $true))
        }
        $now = [DateTimeOffset]::UtcNow
        if (!$Issuer) { return $request.CreateSelfSigned($now.AddDays(-1), $now.AddDays(5)) }
        $cert = $request.Create($Issuer, $now.AddHours(-1), $Issuer.NotAfter.ToUniversalTime(), [RandomNumberGenerator]::GetBytes(16))
        try { [RSACertificateExtensions]::CopyWithPrivateKey($cert, $rsa) } finally { $cert.Dispose() }
    } finally {
        $rsa.Dispose()
    }
}

function New-PublicCopy([X509Certificate2]$Cert) {
    [X509CertificateLoader]::LoadCertificate($Cert.RawData)
}

function Test-NativeStore([X509Certificate2]$Issuer) {
    # CERT_STORE_PROV_MEMORY is discarded on close. Exercise the actual Win32
    # add disposition and ownership tag without touching CurrentUser.
    Add-Type -Namespace OpenSUI -Name MemoryStore -MemberDefinition @'
[System.Runtime.InteropServices.DllImport("crypt32.dll")]
public static extern System.IntPtr CertOpenStore(
    System.IntPtr provider, uint encoding, System.IntPtr cryptProv, uint flags, System.IntPtr parameters);
[System.Runtime.InteropServices.DllImport("crypt32.dll")]
public static extern bool CertCloseStore(System.IntPtr store, uint flags);
'@
    $handle = [OpenSUI.MemoryStore]::CertOpenStore([IntPtr]2, 0, [IntPtr]::Zero, 0, [IntPtr]::Zero)
    $store = [X509Store]::new($handle)
    $public = New-PublicCopy $Issuer
    $duplicate = New-PublicCopy $Issuer
    try {
        Add-NewCertificate $store $public 'first'
        Assert-Fails { Add-NewCertificate $store $duplicate 'second' } 'without replacing'
        Assert-True ($store.Certificates.Count -eq 1 -and $store.Certificates[0].FriendlyName -ceq 'first') 'Replaced an existing certificate'
    } finally {
        $public.Dispose()
        $duplicate.Dispose()
        $store.Dispose()
        [void][OpenSUI.MemoryStore]::CertCloseStore($handle, 0)
    }
}

# Only this test process's chain trusts the synthetic root. Seed ExtraStore to
# simulate an issuer already cached by Windows on the incomplete-chain tests.
function New-SigningChain {
    $chain = [X509Chain]::new()
    $chain.ChainPolicy.TrustMode = [X509ChainTrustMode]::CustomRootTrust
    $chain.ChainPolicy.RevocationMode = [X509RevocationMode]::NoCheck
    if ($trustRoot) { [void]$chain.ChainPolicy.CustomTrustStore.Add($root) }
    if ($cacheIssuer) { [void]$chain.ChainPolicy.ExtraStore.Add($upper) }
    $chain
}

function New-TemporarySigningKey($Pfx, $Password, $Limits) {
    $script:loadedKey = [X509CertificateLoader]::LoadPkcs12($Pfx, $Password, [X509KeyStorageFlags]::EphemeralKeySet, $Limits)
    $script:loadedKey
}

function Get-StoredCertificate($StoreName, $Pin) { $stores[$StoreName][$Pin] }
function Add-TemporaryCertificate($StoreName, $Certificate, $Owner) {
    $pin = $Certificate.Thumbprint
    Assert-True (!$stores[$StoreName].ContainsKey($pin)) 'Replaced a certificate'
    Assert-True ($Certificate.HasPrivateKey -eq ($StoreName -eq 'My')) 'Unexpected key association'
    if ($failure -eq 'race' -and $StoreName -eq 'My') {
        $stores.My[$pin] = $existing
        throw 'Concurrent write'
    }
    if ($failure -eq 'key' -and $StoreName -eq 'My') { throw 'Before leaf write' }
    $stores[$StoreName][$pin] = @{ FriendlyName = $Owner; HasPrivateKey = $Certificate.HasPrivateKey }
    if ($failure -eq $pin) { throw 'After write' }
}
function Remove-TemporaryCertificate($StoreName, $Pin) {
    if ($failure -eq 'cleanup' -and $Pin -eq $lower.Thumbprint) { throw 'Removal failed' }
    $stores[$StoreName].Remove($Pin)
}

function Set-TestPfx([X509Certificate2[]]$Items) {
    $bag = [X509Certificate2Collection]::new($Items)
    $env:WINDOWS_CERTIFICATE_PASSWORD = [guid]::NewGuid().ToString()
    $env:WINDOWS_CERTIFICATE = [Convert]::ToBase64String($bag.Export([X509ContentType]::Pkcs12, $env:WINDOWS_CERTIFICATE_PASSWORD))
}

$directory = [IO.Directory]::CreateTempSubdirectory()
$work = Join-Path $directory.FullName 'opensui-signing'
$marker = Join-Path $work 'imported'
$root = New-TestCertificate Root
$upper = New-TestCertificate Upper $root
$lower = New-TestCertificate Lower $upper
$signer = New-TestCertificate Publisher $lower '1.3.6.1.5.5.7.3.3'
$wrongUsage = New-TestCertificate Server $lower '1.3.6.1.5.5.7.3.1'
$unrelated = New-TestCertificate Stranger $root
$chainCerts = @($upper, $lower, $root, $unrelated) | ForEach-Object { New-PublicCopy $_ }
$complete = @($signer) + $chainCerts
$required = @($signer, $chainCerts[0], $chainCerts[1])
$short = @($signer, $chainCerts[1])
$thumbprint = $signer.Thumbprint
$stores = @{ My = @{}; CA = @{} }
$existing = @{ FriendlyName = 'pre-existing'; HasPrivateKey = $true }
$trustRoot = $true
$cacheIssuer = $false
$failure = ''
try {
    if ($IsWindows) { Test-NativeStore $lower }
    Set-TestPfx $complete
    Invoke-WithSigningIdentity {
        Assert-True (!$env:WINDOWS_CERTIFICATE -and !$env:WINDOWS_CERTIFICATE_PASSWORD) 'PFX secrets still set'
        Assert-True ($stores.My.Count -eq 1 -and $stores.My[$thumbprint].HasPrivateKey) 'Missing signing leaf'
        Assert-True ($stores.CA.Count -eq 2 -and $stores.CA[$upper.Thumbprint] -and $stores.CA[$lower.Thumbprint]) 'Wrong issuer set'
    }
    Remove-SigningIdentity
    Assert-True (!$stores.My.Count -and !$stores.CA.Count -and $loadedKey.Handle -eq [IntPtr]::Zero) 'Leaked signing material'

    $stores.CA[$upper.Thumbprint] = $existing
    Set-TestPfx $required
    Assert-Fails {
        Invoke-WithSigningIdentity {
            Remove-Item -LiteralPath $marker
            throw 'Signing failed'
        }
    } 'Signing failed'
    Assert-True (!$stores.My.Count -and $stores.CA.Count -eq 1 -and $stores.CA[$upper.Thumbprint] -eq $existing) 'Changed an existing issuer'
    $stores.CA.Clear()
    $stores.My[$thumbprint] = $existing
    Set-TestPfx $complete
    Assert-Fails { Invoke-WithSigningIdentity { throw 'Should not sign' } } 'Cannot import'
    Assert-True ($stores.My[$thumbprint] -eq $existing) 'Changed an existing leaf'
    $stores.My.Clear()

    foreach ($failure in @($lower.Thumbprint, $upper.Thumbprint, $thumbprint, 'key', 'race')) {
        Set-TestPfx $complete
        Assert-Fails { Invoke-WithSigningIdentity { throw 'Should not sign' } } 'Cannot import'
        if ($failure -eq 'race') {
            Assert-True ($stores.My[$thumbprint] -eq $existing) 'Deleted a concurrent writer key'
            $stores.My.Clear()
        }
        Assert-True (!$stores.My.Count -and !$stores.CA.Count -and $loadedKey.Handle -eq [IntPtr]::Zero) 'Partial import leaked material'
        Remove-SigningIdentity
    }

    $failure = 'cleanup'
    Set-TestPfx $complete
    Assert-Fails { Invoke-WithSigningIdentity {} } 'cleanup failed'
    Assert-True (!$stores.My.Count -and $stores.CA.Count -eq 1 -and (Test-Path $marker)) 'Cleanup stopped early or lost receipt'
    $failure = ''
    $attempt = $env:GITHUB_RUN_ATTEMPT
    try {
        $env:GITHUB_RUN_ATTEMPT = 'different-attempt'
        Assert-Fails { Remove-SigningIdentity } 'Unexpected signing certificate marker'
        Assert-True ($stores.CA.Count -eq 1) 'Cleaned up a different run'
    } finally {
        $env:GITHUB_RUN_ATTEMPT = $attempt
    }
    Remove-SigningIdentity
    Remove-SigningIdentity
    Assert-True (!$stores.CA.Count -and !(Test-Path $work)) 'Cleanup retry failed'

    foreach ($case in 'incomplete', 'cached', 'untrusted', 'multiple', 'wrong-pin', 'wrong-usage') {
        $cacheIssuer = $case -eq 'cached'
        $trustRoot = $case -ne 'untrusted'
        $thumbprint = $signer.Thumbprint
        switch ($case) {
            'wrong-pin' { $thumbprint = $upper.Thumbprint; Set-TestPfx $complete }
            'wrong-usage' { $thumbprint = $wrongUsage.Thumbprint; Set-TestPfx (@($wrongUsage) + $chainCerts) }
            'multiple' { Set-TestPfx ($complete + $wrongUsage) }
            'untrusted' { Set-TestPfx $complete }
            default { Set-TestPfx $short }
        }
        Assert-Fails { Invoke-WithSigningIdentity { throw 'Should not sign' } } 'Cannot import'
        Assert-True (!$stores.My.Count -and !$stores.CA.Count -and !(Test-Path $work)) "Leaked material on $case"
    }

    # Check a real PKCS#7 certificate bag after cleanup. The source must carry
    # the pinned signer and both intermediates, even on a warm runner.
    $thumbprint = $signer.Thumbprint
    $trustRoot = $true
    $cacheIssuer = $true
    $pkcs7 = Join-Path $directory.FullName 'embedded.p7b'
    foreach ($bag in ($complete, $short, $chainCerts)) {
        $certs = [X509Certificate2Collection]::new([X509Certificate2[]]$bag)
        [IO.File]::WriteAllBytes($pkcs7, $certs.Export([X509ContentType]::Pkcs7))
        if ($bag.Count -eq $complete.Count) { Assert-EmbeddedSigningChain $pkcs7 $signer }
        else { Assert-Fails { Assert-EmbeddedSigningChain $pkcs7 $signer } 'Incomplete' }
    }
    Write-Output 'Offline Windows signing chain and cleanup checks passed'
} finally {
    $env:WINDOWS_CERTIFICATE = $null
    $env:WINDOWS_CERTIFICATE_PASSWORD = $null
    foreach ($cert in ($complete + @($upper, $lower, $root, $wrongUsage, $unrelated))) { $cert.Dispose() }
    $directory.Delete($true)
}
