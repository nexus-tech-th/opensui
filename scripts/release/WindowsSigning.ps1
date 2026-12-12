#requires -Version 7.5
using namespace System.Security.Cryptography
using namespace System.Security.Cryptography.X509Certificates

# The production chain uses Windows system trust and its normal revocation policy.
function New-SigningChain {
    [X509Chain]::new()
}

function Get-SigningIntermediates {
    param([X509Certificate2]$Leaf, [X509Certificate2Collection]$Certificates)

    $codeSigning = '1.3.6.1.5.5.7.3.3'
    $usage = $Leaf.Extensions['2.5.29.37']
    $keyUsage = $Leaf.Extensions['2.5.29.15']
    $constraints = $Leaf.Extensions['2.5.29.19']
    if ($Leaf.Thumbprint -ne $thumbprint -or ($constraints -and $constraints.CertificateAuthority) -or
        ($keyUsage -and !($keyUsage.KeyUsages -band [X509KeyUsageFlags]::DigitalSignature)) -or
        !$usage -or $null -eq $usage.EnhancedKeyUsages[$codeSigning]) {
        throw 'Expected the pinned code signing leaf'
    }

    $supplied = @{}
    foreach ($item in $Certificates) {
        $supplied[$item.GetCertHashString([HashAlgorithmName]::SHA256)] = $item
    }
    $chain = New-SigningChain
    try {
        $chain.ChainPolicy.DisableCertificateDownloads = $true
        [void]$chain.ChainPolicy.ApplicationPolicy.Add([Oid]::new($codeSigning))
        $chain.ChainPolicy.ExtraStore.AddRange($Certificates)
        if (!$chain.Build($Leaf) -or $chain.ChainElements.Count -lt 2) {
            throw 'Cannot build a trusted code signing chain'
        }
        # ExtraStore supplements the OS stores. Even with AIA disabled a cached
        # issuer can complete a chain. Require the exact DER of every non-root.
        for ($i = 0; $i -lt $chain.ChainElements.Count - 1; $i++) {
            $cert = $chain.ChainElements[$i].Certificate
            $source = $supplied[$cert.GetCertHashString([HashAlgorithmName]::SHA256)]
            if (!$source) { throw 'Incomplete code signing chain' }
            if ($i -eq 0) { continue }
            $ca = $source.Extensions['2.5.29.19']
            if (!$ca -or !$ca.CertificateAuthority -or $source.HasPrivateKey) {
                throw 'Expected a public intermediate CA certificate'
            }
            $source
        }
    } finally {
        $chain.Dispose()
    }
}

function Assert-EmbeddedSigningChain {
    param([string]$Path, [X509Certificate2]$Signer)
    # On Windows this reads the Authenticode PKCS#7 certificate collection from
    # the PE. WinVerifyTrust alone can succeed using locally cached issuers.
    $embedded = [X509Certificate2Collection]::new()
    try {
        $embedded.Import($Path, $null, [X509KeyStorageFlags]::EphemeralKeySet)
        [void](Get-SigningIntermediates $Signer $embedded)
    } finally {
        foreach ($cert in $embedded) { $cert.Dispose() }
    }
}

function Get-StoredCertificate {
    param([ValidateSet('My', 'CA')][string]$StoreName, [string]$Pin)
    $path = "Cert:\CurrentUser\$StoreName\$Pin"
    if (Test-Path -LiteralPath $path) { Get-Item -LiteralPath $path }
}

function Add-NewCertificate {
    param([X509Store]$Store, [X509Certificate2]$Certificate, [string]$Owner)
    # X509Store.Add replaces matching contexts. CERT_STORE_ADD_NEW must fail
    # atomically if another writer installed a certificate after our preflight.
    if (!('OpenSUI.SigningStore' -as [type])) {
        Add-Type -Namespace OpenSUI -Name SigningStore -MemberDefinition @'
[System.Runtime.InteropServices.DllImport("crypt32.dll", SetLastError = true)]
public static extern bool CertAddCertificateContextToStore(
    System.IntPtr store, System.IntPtr context, uint disposition, System.IntPtr added);
'@
    }
    $Certificate.FriendlyName = $Owner
    if (![OpenSUI.SigningStore]::CertAddCertificateContextToStore(
        $Store.StoreHandle, $Certificate.Handle, 1, [IntPtr]::Zero)) {
        throw 'Cannot add temporary certificate without replacing an existing certificate'
    }
}

function Add-TemporaryCertificate {
    param([ValidateSet('My', 'CA')][string]$StoreName, [X509Certificate2]$Certificate, [string]$Owner)
    $store = [X509Store]::new($StoreName, [StoreLocation]::CurrentUser)
    try {
        $store.Open([OpenFlags]::ReadWrite)
        Add-NewCertificate $store $Certificate $Owner
    } finally {
        $store.Dispose()
    }
}

function Remove-TemporaryCertificate {
    param([ValidateSet('My', 'CA')][string]$StoreName, [string]$Pin)
    $path = "Cert:\CurrentUser\$StoreName\$Pin"
    if ($StoreName -eq 'My') {
        Remove-Item -LiteralPath $path -DeleteKey -Confirm:$false
    } else {
        Remove-Item -LiteralPath $path -Confirm:$false
    }
}

function Remove-SigningIdentity {
    param($Receipt)
    # In the signing process use our original plan, even if a tool removed the
    # receipt. Only a separate recovery invocation needs to read it from disk.
    if (!$Receipt) {
        if (!(Test-Path -LiteralPath $marker)) { return }
        $Receipt = Get-Content -LiteralPath $marker -Raw | ConvertFrom-Json
    }
    if ($Receipt.run -cne "$env:GITHUB_RUN_ID/$env:GITHUB_RUN_ATTEMPT" -or
        $Receipt.leaf -ne $thumbprint -or $Receipt.owner -cnotmatch '\AOpenSUI-[0-9a-f]{32}\z') {
        throw 'Unexpected signing certificate marker'
    }
    $failed = $false
    foreach ($store in 'My', 'CA') {
        $pins = if ($store -eq 'My') { $thumbprint } else { $Receipt.intermediates }
        foreach ($pin in $pins) {
            try {
                if ($pin -notmatch '\A[0-9a-fA-F]{40}\z') { throw 'Invalid certificate pin' }
                $cert = Get-StoredCertificate $store $pin
                if (!$cert -or $cert.FriendlyName -cne $Receipt.owner) { continue }
                if ($store -eq 'CA' -and $cert.HasPrivateKey) { throw 'Unexpected CA key' }
                Remove-TemporaryCertificate $store $pin
                if (Get-StoredCertificate $store $pin) { throw 'Certificate removal failed' }
            } catch {
                # Attempt every remaining entry and keep the receipt for the retry.
                $failed = $true
            }
        }
    }
    if ($failed) { throw 'Temporary signing certificate cleanup failed' }
    if (Test-Path -LiteralPath $work) { Remove-Item -LiteralPath $work -Recurse -Force }
}

function New-TemporarySigningKey {
    param([byte[]]$Pfx, [string]$Password, [Pkcs12LoaderLimits]$Limits)
    [X509CertificateLoader]::LoadPkcs12($Pfx, $Password, [X509KeyStorageFlags]::UserKeySet, $Limits)
}

function Import-SigningIdentity {
    param([hashtable]$Receipt)
    $encoded = $env:WINDOWS_CERTIFICATE
    $password = $env:WINDOWS_CERTIFICATE_PASSWORD
    $env:WINDOWS_CERTIFICATE = $null
    $env:WINDOWS_CERTIFICATE_PASSWORD = $null
    if ([string]::IsNullOrWhiteSpace($encoded) -or [string]::IsNullOrWhiteSpace($password)) {
        throw 'WINDOWS_CERTIFICATE and WINDOWS_CERTIFICATE_PASSWORD are required'
    }
    $preview = $null
    $pfx = $null
    try {
        $pfx = [Convert]::FromBase64String($encoded)
        # Keep .NET's random key names and default provider. Never honor a PFX
        # request to reuse an existing Windows key container.
        $limits = [Pkcs12LoaderLimits]::new()
        $limits.MaxKeys = 1
        $preview = [X509CertificateLoader]::LoadPkcs12Collection(
            $pfx, $password, [X509KeyStorageFlags]::EphemeralKeySet, $limits)
        $identities = @($preview | Where-Object HasPrivateKey)
        if ($identities.Count -ne 1) { throw 'Expected one signing key' }
        $issuers = @(Get-SigningIntermediates $identities[0] $preview)
        if (Get-StoredCertificate My $thumbprint) { throw 'Certificate already installed' }
        $missing = @($issuers | Where-Object { !(Get-StoredCertificate CA $_.Thumbprint) })

        # Record the plan before the first write. Only a matching per-run tag on
        # the added context proves ownership, including after a partial failure.
        $Receipt.run = "$env:GITHUB_RUN_ID/$env:GITHUB_RUN_ATTEMPT"
        $Receipt.owner = 'OpenSUI-' + [guid]::NewGuid().ToString('N')
        $Receipt.leaf = $thumbprint
        $Receipt.intermediates = @($missing | ForEach-Object Thumbprint)
        $Receipt | ConvertTo-Json | Set-Content -LiteralPath "$marker.pending" -Encoding utf8NoBOM
        Move-Item -LiteralPath "$marker.pending" -Destination $marker
        foreach ($issuer in $missing) {
            $public = [X509CertificateLoader]::LoadCertificate($issuer.RawData)
            try { Add-TemporaryCertificate CA $public $Receipt.owner } finally { $public.Dispose() }
        }

        # SignTool runs out of process. A temporary user key lives until this
        # certificate is disposed, including if adding it to My fails.
        $leaf = New-TemporarySigningKey $pfx $password $limits
        try {
            if (!$leaf.HasPrivateKey -or $leaf.Thumbprint -ne $thumbprint) { throw 'Unexpected signing identity' }
            Add-TemporaryCertificate My $leaf $Receipt.owner
            return $leaf
        } catch {
            $leaf.Dispose()
            throw
        }
    } catch {
        throw 'Cannot import the expected signing certificate. Check the PFX, password, pin, complete trusted code signing chain and CurrentUser stores.'
    } finally {
        if ($pfx) { [Array]::Clear($pfx) }
        foreach ($item in $preview) { $item.Dispose() }
    }
}

function Invoke-WithSigningIdentity {
    param([scriptblock]$Sign)
    New-Item -ItemType Directory -Path $work | Out-Null
    $leaf = $null
    $receipt = @{}
    try {
        $leaf = Import-SigningIdentity $receipt
        & $Sign
    } finally {
        try {
            if ($receipt.Count) { Remove-SigningIdentity $receipt }
            else { Remove-Item -LiteralPath $work -Recurse -Force }
        } finally {
            if ($leaf) { $leaf.Dispose() }
        }
    }
}
