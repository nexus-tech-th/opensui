#requires -Version 5.1
<#
.SYNOPSIS
  OpenSUI universal Windows installer.
.DESCRIPTION
  Downloads the verified opensui.exe release binary for x86_64 Windows and
  installs it into %LOCALAPPDATA%\OpenSUI\bin by default.
  -Service requires a build with per-user Task Scheduler logon task support.
  For a source build, run .\scripts\install.ps1 -FromSource -Service from a checkout.
#>
[CmdletBinding()]
param(
    [ValidateSet('auto', 'server', 'desktop', 'cli')]
    [string]$Mode = 'auto',

    [string]$Version,

    [string]$Prefix,

    [switch]$System,
    [switch]$Service,
    [switch]$NoService,
    [switch]$FromSource,
    [switch]$NoModifyPath,
    [Alias('y')]
    [switch]$Yes,
    [switch]$DryRun,
    [switch]$DetectOnly
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$script:AppName = 'opensui'
$script:GitHubRepo = 'nexus-tech-th/opensui'
$script:DefaultReleaseBaseUrl = 'https://github.com/nexus-tech-th/opensui/releases'
$script:ChecksumManifest = 'SHA256SUMS.txt'
$script:MaxArchiveEntries = 16
$script:MaxArchiveUncompressedBytes = [int64]256 * 1024 * 1024
$script:TempRoot = $null
$script:InstallerBoundParameters = $PSBoundParameters

try {
    $securityProtocols = [Net.SecurityProtocolType]::Tls12
    try {
        $securityProtocols = $securityProtocols -bor [Net.SecurityProtocolType]::Tls13
    } catch {
        # TLS 1.3 is unavailable on older .NET Framework releases; TLS 1.2 remains mandatory.
    }
    [Net.ServicePointManager]::SecurityProtocol = $securityProtocols
} catch {
    throw 'TLS 1.2 or newer is required but could not be enabled in this PowerShell runtime.'
}

function Write-Failure {
    param([Parameter(Mandatory = $true)][string]$Message)
    Write-Host "error: $Message" -ForegroundColor Red
}

function Test-LoopbackHttpUrl {
    param([Parameter(Mandatory = $true)][uri]$Uri)
    return ($Uri.Scheme -eq 'http' -and
        ($Uri.Host -eq '127.0.0.1' -or $Uri.Host -eq 'localhost') -and
        [string]::IsNullOrEmpty($Uri.UserInfo))
}

function Assert-DownloadUrlSafe {
    param(
        [Parameter(Mandatory = $true)][uri]$Uri,
        [Parameter(Mandatory = $true)][bool]$AllowLoopbackHttp
    )
    if (-not [string]::IsNullOrEmpty($Uri.UserInfo)) {
        throw 'release URLs must not contain embedded credentials'
    }
    if ($Uri.Scheme -eq 'https') {
        return
    }
    if ($AllowLoopbackHttp -and (Test-LoopbackHttpUrl -Uri $Uri)) {
        return
    }
    throw "refusing non-HTTPS release URL: $($Uri.AbsoluteUri)"
}

function Invoke-SecureDownload {
    param(
        [Parameter(Mandatory = $true)][string]$Uri,
        [Parameter(Mandatory = $true)][string]$OutFile,
        [Parameter(Mandatory = $true)][bool]$AllowLoopbackHttp
    )

    $current = [uri]$Uri
    for ($redirectCount = 0; $redirectCount -le 8; $redirectCount++) {
        Assert-DownloadUrlSafe -Uri $current -AllowLoopbackHttp:$AllowLoopbackHttp

        $request = [System.Net.HttpWebRequest]::Create($current)
        $request.AllowAutoRedirect = $false
        $request.Timeout = 30000
        $request.ReadWriteTimeout = 30000
        $request.UserAgent = 'opensui-installer/0.1'

        $response = $null
        try {
            try {
                $response = [System.Net.HttpWebResponse]$request.GetResponse()
            } catch [System.Net.WebException] {
                $webResponse = $_.Exception.Response
                if ($null -eq $webResponse) {
                    throw
                }
                $response = [System.Net.HttpWebResponse]$webResponse
            }

            $statusCode = [int]$response.StatusCode
            if ($statusCode -ge 300 -and $statusCode -lt 400) {
                $location = $response.Headers['Location']
                if ([string]::IsNullOrWhiteSpace($location)) {
                    throw "release server returned redirect HTTP $statusCode without a Location header"
                }
                $current = New-Object System.Uri($current, $location)
                continue
            }

            if ($statusCode -lt 200 -or $statusCode -ge 300) {
                throw "release server returned HTTP $statusCode for $($current.AbsoluteUri)"
            }

            $inputStream = $null
            $outputStream = $null
            try {
                $inputStream = $response.GetResponseStream()
                $outputStream = [System.IO.File]::Create($OutFile)
                $inputStream.CopyTo($outputStream, 81920)
            } finally {
                if ($null -ne $outputStream) { $outputStream.Dispose() }
                if ($null -ne $inputStream) { $inputStream.Dispose() }
            }
            return
        } finally {
            if ($null -ne $response) { $response.Dispose() }
        }
    }

    throw 'release server redirected too many times'
}

function Read-Sha256SumsStrict {
    param(
        [Parameter(Mandatory = $true)][string]$Text,
        [Parameter(Mandatory = $true)][string]$FileName
    )

    $found = $null
    # No max-substrings argument: PowerShell 7 reads a negative count as "split from the
    # right", so the old `, -1` returned the whole manifest as one line and rejected it.
    $lines = $Text -split '\r?\n'
    foreach ($line in $lines) {
        if ($line.Length -eq 0) { continue }
        if ($line -notmatch '^([0-9a-f]{64})  (.+)$') {
            throw 'SHA256SUMS.txt is malformed; expected exactly "<64 lowercase hex>  <filename>" per line'
        }
        $digest = $Matches[1]
        $name = $Matches[2]
        if ($name -eq $FileName) {
            if ($null -ne $found) {
                throw "SHA256SUMS.txt contains duplicate entries for $FileName"
            }
            $found = $digest
        }
    }
    return $found
}

function Resolve-VersionFromSha256Sums {
    param(
        [Parameter(Mandatory = $true)][string]$Text,
        [Parameter(Mandatory = $true)][string]$TargetTriple
    )

    $resolved = $null
    $suffix = "-$TargetTriple.zip"
    # No max-substrings argument: PowerShell 7 reads a negative count as "split from the
    # right", so the old `, -1` returned the whole manifest as one line and rejected it.
    $lines = $Text -split '\r?\n'
    foreach ($line in $lines) {
        if ($line.Length -eq 0) { continue }
        if ($line -notmatch '^([0-9a-f]{64})  (.+)$') {
            throw 'SHA256SUMS.txt is malformed; expected exactly "<64 lowercase hex>  <filename>" per line'
        }
        $name = $Matches[2]
        if ($name.StartsWith('opensui-v') -and $name.EndsWith($suffix)) {
            $length = $name.Length - 'opensui-v'.Length - $suffix.Length
            if ($length -gt 0) {
                $candidate = $name.Substring('opensui-v'.Length, $length)
                if ($null -ne $resolved -and $resolved -ne $candidate) {
                    throw 'SHA256SUMS.txt contains conflicting versions for the Windows archive'
                }
                $resolved = $candidate
            }
        }
    }

    if ($null -eq $resolved) {
        throw "latest release checksum manifest does not contain an archive for $TargetTriple"
    }
    return "v$resolved"
}

function Assert-ValidVersion {
    param([Parameter(Mandatory = $true)][string]$Value)
    if ($Value -notmatch '^v[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.-]+)*$') {
        throw "invalid version '$Value' (expected vX.Y.Z, optionally with semver pre-release/build suffixes)"
    }
}

function Assert-SafeZipEntryName {
    param([Parameter(Mandatory = $true)][string]$Name)

    if ($Name.Length -eq 0 -or $Name.IndexOf([char]0) -ge 0) {
        throw 'zip archive contains an empty or NUL-containing entry name'
    }
    $normalized = $Name -replace '\\', '/'
    if ($normalized.StartsWith('/') -or $normalized.StartsWith('\\') -or $normalized -match '^[A-Za-z]:') {
        throw "zip archive contains absolute path entry '$Name'"
    }
    foreach ($part in ($normalized -split '/')) {
        if ($part -eq '..') {
            throw "zip archive contains traversal entry '$Name'"
        }
    }
    if ($normalized -match '[<>:"|?*]' -or $normalized -match '[\x00-\x1f]') {
        throw "zip archive entry '$Name' contains characters that are unsafe on Windows"
    }
    foreach ($part in ($normalized -split '/')) {
        if ($part -match '[. ]$' -or $part -match '^(?i)(con|prn|aux|nul|com[1-9]|lpt[1-9])(\..*)?$') {
            throw "zip archive entry '$Name' uses a reserved or ambiguous Windows path segment"
        }
    }
}

function Expand-ZipArchiveSafely {
    param(
        [Parameter(Mandatory = $true)][string]$ZipPath,
        [Parameter(Mandatory = $true)][string]$Destination
    )

    Add-Type -AssemblyName System.IO.Compression | Out-Null
    Add-Type -AssemblyName System.IO.Compression.FileSystem | Out-Null

    $zip = [System.IO.Compression.ZipFile]::OpenRead($ZipPath)
    try {
        if ($zip.Entries.Count -gt $script:MaxArchiveEntries) {
            throw "zip archive contains $($zip.Entries.Count) entries, exceeding the $($script:MaxArchiveEntries)-entry safety cap"
        }

        $declaredUncompressedBytes = [int64]0
        foreach ($entry in $zip.Entries) {
            Assert-SafeZipEntryName -Name $entry.FullName

            $mode = [int]($entry.ExternalAttributes -shr 16)
            $type = $mode -band 0xF000
            $isDirectory = $entry.FullName.EndsWith('/')
            if ($type -eq 0xA000) {
                throw "zip archive contains symbolic link entry '$($entry.FullName)'"
            }
            if ($mode -ne 0) {
                if ($isDirectory -and $type -ne 0x4000 -and $type -ne 0) {
                    throw "zip archive contains non-directory entry with directory name '$($entry.FullName)'"
                }
                if (-not $isDirectory -and $type -ne 0x8000 -and $type -ne 0) {
                    throw "zip archive contains non-regular entry '$($entry.FullName)'"
                }
            }

            if (-not $isDirectory) {
                $declaredUncompressedBytes += [int64]($entry.Length)
                if ($declaredUncompressedBytes -gt $script:MaxArchiveUncompressedBytes) {
                    throw 'zip archive declares more than 256 MiB of uncompressed data; refusing extraction'
                }
            }
        }

        $rootFull = [System.IO.Path]::GetFullPath($Destination)
        $rootPrefix = $rootFull.TrimEnd([System.IO.Path]::DirectorySeparatorChar) + [System.IO.Path]::DirectorySeparatorChar
        $totalUncompressedBytes = [int64]0
        foreach ($entry in $zip.Entries) {
            $destinationPath = [System.IO.Path]::GetFullPath((Join-Path -Path $rootFull -ChildPath $entry.FullName))
            if (-not $destinationPath.StartsWith($rootPrefix, [System.StringComparison]::OrdinalIgnoreCase)) {
                throw "zip entry '$($entry.FullName)' would escape the extraction directory"
            }

            if ($entry.FullName.EndsWith('/')) {
                [System.IO.Directory]::CreateDirectory($destinationPath) | Out-Null
                continue
            }

            $parent = [System.IO.Path]::GetDirectoryName($destinationPath)
            if (-not [string]::IsNullOrEmpty($parent)) {
                [System.IO.Directory]::CreateDirectory($parent) | Out-Null
            }

            $inputStream = $null
            $outputStream = $null
            try {
                $inputStream = $entry.Open()
                $outputStream = [System.IO.File]::Create($destinationPath)
                $buffer = New-Object byte[] 81920
                $entryUncompressedBytes = [int64]0
                while (($bytesRead = $inputStream.Read($buffer, 0, $buffer.Length)) -gt 0) {
                    if (($totalUncompressedBytes + $bytesRead) -gt $script:MaxArchiveUncompressedBytes) {
                        throw 'zip archive uncompressed data exceeds the 256 MiB safety cap; refusing extraction'
                    }
                    $outputStream.Write($buffer, 0, $bytesRead)
                    $totalUncompressedBytes += $bytesRead
                    $entryUncompressedBytes += $bytesRead
                }
                if ($entryUncompressedBytes -ne [int64]($entry.Length)) {
                    throw "zip entry '$($entry.FullName)' uncompressed size does not match its central-directory metadata"
                }
            } finally {
                if ($null -ne $outputStream) { $outputStream.Dispose() }
                if ($null -ne $inputStream) { $inputStream.Dispose() }
            }
        }
    } finally {
        $zip.Dispose()
    }
}

function Test-WindowsLogonTaskSupport {
    param([Parameter(Mandatory = $true)][string]$Binary)

    # v0.3.0 accepts --help on Windows but rejects the print-only operation.
    # Drain both pipes privately. Task XML includes the user's SID and paths,
    # and CLI diagnostics can contain environment values.
    $probe = [System.Diagnostics.Process]::new()
    try {
        $probe.StartInfo.FileName = $Binary
        $probe.StartInfo.Arguments = 'service install --print-unit'
        $probe.StartInfo.UseShellExecute = $false
        $probe.StartInfo.CreateNoWindow = $true
        $probe.StartInfo.RedirectStandardOutput = $true
        $probe.StartInfo.RedirectStandardError = $true
        $probe.Start() | Out-Null
        $stdout = $probe.StandardOutput.BaseStream.CopyToAsync([System.IO.Stream]::Null)
        $stderr = $probe.StandardError.BaseStream.CopyToAsync([System.IO.Stream]::Null)
        $probe.WaitForExit()
        $stdout.Wait()
        $stderr.Wait()
        return $probe.ExitCode -eq 0
    } catch {
        return $false
    } finally {
        $probe.Dispose()
    }
}

function Install-FileAtomicallyWindows {
    param(
        [Parameter(Mandatory = $true)][string]$Source,
        [Parameter(Mandatory = $true)][string]$Destination
    )

    $destinationDir = Split-Path -Parent $Destination
    [System.IO.Directory]::CreateDirectory($destinationDir) | Out-Null
    $tempDestination = Join-Path $destinationDir ('.opensui-install-' + [guid]::NewGuid().ToString('N') + '.tmp')
    try {
        Copy-Item -LiteralPath $Source -Destination $tempDestination -Force
        Move-Item -LiteralPath $tempDestination -Destination $Destination -Force
    } catch {
        if (Test-Path -LiteralPath $tempDestination) {
            Remove-Item -LiteralPath $tempDestination -Force -ErrorAction SilentlyContinue
        }
        throw
    }
}

function Get-OpenSUIWindowsEnvironment {
    $archValue = $env:PROCESSOR_ARCHITEW6432
    if ([string]::IsNullOrWhiteSpace($archValue)) {
        $archValue = $env:PROCESSOR_ARCHITECTURE
    }

    switch -Regex ($archValue) {
        '^(AMD64|x86_64)$' { $arch = 'x86_64'; break }
        '^(x86|ARM64|aarch64|arm64)$' {
            throw "unsupported Windows CPU architecture '$archValue'; only x86_64-pc-windows-msvc is currently published"
        }
        default { throw "unsupported or unknown Windows CPU architecture '$archValue'" }
    }

    $isContainer = $false
    if ((Test-Path -LiteralPath '/.dockerenv') -or -not [string]::IsNullOrWhiteSpace($env:container)) {
        $isContainer = $true
    }

    $isSsh = (-not [string]::IsNullOrWhiteSpace($env:SSH_CONNECTION) -or
        -not [string]::IsNullOrWhiteSpace($env:SSH_CLIENT) -or
        -not [string]::IsNullOrWhiteSpace($env:SSH_TTY))
    $hasDisplay = [Environment]::UserInteractive

    if ($isContainer) {
        $profile = 'container'
    } elseif ($isSsh -or -not $hasDisplay) {
        $profile = 'headless-server'
    } else {
        $profile = 'desktop'
    }

    $resolvedMode = $Mode
    if ($Mode -eq 'auto') {
        if ($profile -eq 'desktop') { $resolvedMode = 'desktop' } else { $resolvedMode = 'server' }
    }

    return [pscustomobject]@{
        OS = 'windows'
        ARCH = $arch
        TARGET = 'x86_64-pc-windows-msvc'
        IS_CONTAINER = $(if ($isContainer) { 'true' } else { 'false' })
        IS_WSL = 'false'
        IS_SSH = $(if ($isSsh) { 'true' } else { 'false' })
        HAS_DISPLAY = $(if ($hasDisplay) { 'true' } else { 'false' })
        HAS_SYSTEMD = 'false'
        HAS_LAUNCHD = 'false'
        PROFILE = $profile
        MODE = $resolvedMode
        SERVICE_MANAGER = 'task-scheduler'
    }
}

function Write-DetectionPairs {
    param([Parameter(Mandatory = $true)]$Detection)
    foreach ($name in @('OS', 'ARCH', 'TARGET', 'IS_CONTAINER', 'IS_WSL', 'IS_SSH', 'HAS_DISPLAY', 'HAS_SYSTEMD', 'HAS_LAUNCHD', 'PROFILE', 'MODE', 'SERVICE_MANAGER')) {
        Write-Output "$name=$($Detection.$name)"
    }
}

function New-ReleaseAssetUri {
    param(
        [Parameter(Mandatory = $true)][string]$BaseUrl,
        [string]$ReleaseVersion,
        [Parameter(Mandatory = $true)][string]$AssetName
    )
    if ([string]::IsNullOrWhiteSpace($ReleaseVersion)) {
        return "$BaseUrl/latest/download/$AssetName"
    }
    return "$BaseUrl/download/$ReleaseVersion/$AssetName"
}

function Get-SourceCheckoutRoot {
    $scriptsRoot = Split-Path -Parent $PSCommandPath
    $repoRoot = Split-Path -Parent $scriptsRoot
    if ((Test-Path -LiteralPath (Join-Path $repoRoot 'Cargo.toml')) -and
        (Test-Path -LiteralPath (Join-Path $repoRoot 'crates\opensui-cli\Cargo.toml'))) {
        return $repoRoot
    }
    return $null
}

function Build-OpenSUIFromSource {
    $cargo = Get-Command cargo -ErrorAction SilentlyContinue
    if ($null -eq $cargo) {
        throw '-FromSource requires cargo; install Rust or omit -FromSource to use a release binary'
    }

    $repoRoot = Get-SourceCheckoutRoot
    if ($null -eq $repoRoot) {
        $git = Get-Command git -ErrorAction SilentlyContinue
        if ($null -eq $git) {
            throw '-FromSource outside a checkout requires git'
        }
        $repoRoot = Join-Path $script:TempRoot 'source'
        Write-Host "Cloning $($script:GitHubRepo) for source build..."
        & git clone --depth 1 "https://github.com/$($script:GitHubRepo).git" $repoRoot | Out-Host
        if ($LASTEXITCODE -ne 0) { throw 'git clone failed' }
    }

    $embedFeature = $false
    $webUi = Join-Path $repoRoot 'apps\web-ui'
    $pnpm = Get-Command pnpm -ErrorAction SilentlyContinue
    if ($null -ne $pnpm -and (Test-Path -LiteralPath (Join-Path $webUi 'package.json'))) {
        Write-Host 'Building Web UI for embedded release binary...'
        Push-Location $webUi
        try {
            & pnpm install --frozen-lockfile | Out-Host
            $installExit = $LASTEXITCODE
            if ($installExit -eq 0) {
                & pnpm build | Out-Host
                $buildExit = $LASTEXITCODE
            } else {
                $buildExit = $installExit
            }
        } finally {
            Pop-Location
        }
        $cliManifest = Join-Path $repoRoot 'crates\opensui-cli\Cargo.toml'
        if ($buildExit -eq 0 -and (Select-String -LiteralPath $cliManifest -Pattern '^embed-web-ui\s*=' -Quiet)) {
            $embedFeature = $true
        }
    }

    Write-Host 'Building opensui release binary (this can take several minutes)...'
    Push-Location $repoRoot
    try {
        if ($embedFeature) {
            & cargo build --release --locked --bin opensui --features embed-web-ui | Out-Host
        } else {
            & cargo build --release --locked --bin opensui | Out-Host
        }
        if ($LASTEXITCODE -ne 0) { throw 'cargo release build failed' }
    } finally {
        Pop-Location
    }

    $binary = Join-Path $repoRoot 'target\release\opensui.exe'
    if (-not (Test-Path -LiteralPath $binary -PathType Leaf)) {
        throw "cargo completed but $binary is missing"
    }
    return $binary
}

function Invoke-OpenSUIInstall {
    if (-not $script:InstallerBoundParameters.ContainsKey('Mode') -and -not [string]::IsNullOrWhiteSpace($env:OPENSUI_INSTALL_MODE)) {
        $Mode = $env:OPENSUI_INSTALL_MODE.ToLowerInvariant()
    }
    if ($Mode -notin @('auto', 'server', 'desktop', 'cli')) {
        throw "invalid mode '$Mode' (expected auto, server, desktop, or cli)"
    }
    if (-not $script:InstallerBoundParameters.ContainsKey('Version') -and -not [string]::IsNullOrWhiteSpace($env:OPENSUI_VERSION)) {
        $Version = $env:OPENSUI_VERSION
    }
    if (-not $script:InstallerBoundParameters.ContainsKey('Prefix') -and -not [string]::IsNullOrWhiteSpace($env:OPENSUI_INSTALL_DIR)) {
        $Prefix = $env:OPENSUI_INSTALL_DIR
    }

    if (-not [string]::IsNullOrWhiteSpace($Version)) {
        if (-not $Version.StartsWith('v')) { $Version = "v$Version" }
        Assert-ValidVersion -Value $Version
    }

    $explicitBaseUrl = [bool](Test-Path -LiteralPath 'Env:OPENSUI_INSTALL_BASE_URL')
    $releaseBaseUrl = $script:DefaultReleaseBaseUrl
    if ($explicitBaseUrl) {
        if ([string]::IsNullOrWhiteSpace($env:OPENSUI_INSTALL_BASE_URL)) {
            throw 'OPENSUI_INSTALL_BASE_URL is set but empty'
        }
        $releaseBaseUrl = $env:OPENSUI_INSTALL_BASE_URL
    }
    $releaseBaseUrl = $releaseBaseUrl.TrimEnd('/')
    $baseUri = $null
    if (-not [uri]::TryCreate($releaseBaseUrl, [System.UriKind]::Absolute, [ref]$baseUri)) {
        throw "invalid release base URL '$releaseBaseUrl'"
    }
    if (-not [string]::IsNullOrEmpty($baseUri.UserInfo)) {
        throw 'release base URL must not contain embedded credentials'
    }
    $allowLoopbackHttp = $false
    if ($baseUri.Scheme -eq 'http') {
        if (-not $explicitBaseUrl -or -not (Test-LoopbackHttpUrl -Uri $baseUri)) {
            throw 'release downloads require HTTPS; loopback HTTP is allowed only through an explicit OPENSUI_INSTALL_BASE_URL test override'
        }
        $allowLoopbackHttp = $true
    } elseif ($baseUri.Scheme -ne 'https') {
        throw "release base URL must use HTTPS (got '$($baseUri.Scheme)')"
    }

    $detection = Get-OpenSUIWindowsEnvironment
    if ($DetectOnly) {
        Write-DetectionPairs -Detection $detection
        return
    }

    if ($Service -and $NoService) {
        throw 'Choose either -Service or -NoService.'
    }
    if ($Service -and $System) {
        throw 'Windows supports only a per-user Task Scheduler logon task. Omit -System when using -Service.'
    }

    if ([string]::IsNullOrWhiteSpace($Prefix)) {
        if ($System) {
            $Prefix = Join-Path $env:ProgramFiles 'OpenSUI\bin'
        } elseif (-not [string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
            $Prefix = Join-Path $env:LOCALAPPDATA 'OpenSUI\bin'
        } else {
            $Prefix = Join-Path $HOME 'AppData\Local\OpenSUI\bin'
        }
    }
    $installDir = [System.IO.Path]::GetFullPath($Prefix)
    $installBin = Join-Path $installDir 'opensui.exe'

    if ($DryRun) {
        $displayVersion = $(if ([string]::IsNullOrWhiteSpace($Version)) { '<latest release>' } else { $Version })
        $archiveName = $(if ([string]::IsNullOrWhiteSpace($Version)) { 'opensui-v<resolved>-x86_64-pc-windows-msvc.zip' } else { "opensui-$Version-x86_64-pc-windows-msvc.zip" })
        Write-Output 'DRY_RUN=true'
        Write-DetectionPairs -Detection $detection
        Write-Output "VERSION=$displayVersion"
        Write-Output "INSTALL_DIR=$installDir"
        Write-Output "INSTALL_BIN=$installBin"
        Write-Output "ARCHIVE_NAME=$archiveName"
        Write-Output "MODIFY_PATH=$(if ($NoModifyPath) { 'false' } else { 'true' })"
        Write-Output "INSTALL_LOGON_TASK=$(if ($Service) { 'true' } else { 'false' })"
        Write-Output ''
        Write-Output 'OpenSUI installation plan (no files will be downloaded or changed):'
        if ($FromSource) {
            Write-Output '  1. Build from the local checkout using cargo build --release --bin opensui'
        } else {
            Write-Output "  1. Download $(New-ReleaseAssetUri -BaseUrl $releaseBaseUrl -ReleaseVersion $Version -AssetName $script:ChecksumManifest)"
            Write-Output "  2. Download $(New-ReleaseAssetUri -BaseUrl $releaseBaseUrl -ReleaseVersion $Version -AssetName $archiveName)"
            Write-Output '  3. Verify the exact SHA256SUMS.txt entry before extraction'
            Write-Output '  4. Reject unsafe zip paths before extraction'
        }
        if ($Service) {
            Write-Output '     Check Windows logon task support on the staged binary. Stop before installation if the check fails.'
        }
        Write-Output "  5. Install $installBin"
        Write-Output "  6. Run $installBin init"
        if ($Service) {
            Write-Output "  7. Register and start a per-user Task Scheduler logon task with $installBin service install --start"
        }
        return
    }

    $script:TempRoot = Join-Path ([System.IO.Path]::GetTempPath()) ('opensui-install-' + [guid]::NewGuid().ToString('N'))
    [System.IO.Directory]::CreateDirectory($script:TempRoot) | Out-Null

    if ($FromSource) {
        $binarySource = Build-OpenSUIFromSource
    } else {
        $checksumPath = Join-Path $script:TempRoot $script:ChecksumManifest
        $checksumUrl = New-ReleaseAssetUri -BaseUrl $releaseBaseUrl -ReleaseVersion $Version -AssetName $script:ChecksumManifest
        Write-Host 'Downloading OpenSUI checksum manifest...'
        try {
            Invoke-SecureDownload -Uri $checksumUrl -OutFile $checksumPath -AllowLoopbackHttp:$allowLoopbackHttp
        } catch {
            throw "could not download the OpenSUI checksum manifest from $checksumUrl. The release may not be published yet; use -FromSource or pass -Version vX.Y.Z for a published release. $($_.Exception.Message)"
        }

        $checksumText = [System.IO.File]::ReadAllText($checksumPath)
        if ([string]::IsNullOrWhiteSpace($Version)) {
            $Version = Resolve-VersionFromSha256Sums -Text $checksumText -TargetTriple 'x86_64-pc-windows-msvc'
            Assert-ValidVersion -Value $Version
            Write-Host "Resolved latest release: $Version"
        }

        $archiveName = "opensui-$Version-x86_64-pc-windows-msvc.zip"
        $archivePath = Join-Path $script:TempRoot $archiveName
        $archiveUrl = New-ReleaseAssetUri -BaseUrl $releaseBaseUrl -ReleaseVersion $Version -AssetName $archiveName
        Write-Host "Downloading $archiveName..."
        try {
            Invoke-SecureDownload -Uri $archiveUrl -OutFile $archivePath -AllowLoopbackHttp:$allowLoopbackHttp
        } catch {
            throw "could not download the OpenSUI release asset from $archiveUrl. The release may not be published yet; use -FromSource or pass -Version vX.Y.Z for a published release. $($_.Exception.Message)"
        }

        $expectedHex = Read-Sha256SumsStrict -Text $checksumText -FileName $archiveName
        if ($null -eq $expectedHex) {
            throw "checksum manifest does not contain an exact entry for $archiveName; refusing to install"
        }
        $actualHex = (Get-FileHash -LiteralPath $archivePath -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($actualHex -ne $expectedHex) {
            throw "SHA-256 checksum mismatch for $archiveName; refusing to install a tampered or corrupt archive"
        }
        Write-Host 'SHA-256 checksum verified.'

        $extractDir = Join-Path $script:TempRoot 'extract'
        [System.IO.Directory]::CreateDirectory($extractDir) | Out-Null
        Expand-ZipArchiveSafely -ZipPath $archivePath -Destination $extractDir
        $binarySource = Join-Path $extractDir 'opensui.exe'
        if (-not (Test-Path -LiteralPath $binarySource -PathType Leaf)) {
            throw 'archive does not contain the required top-level opensui.exe binary'
        }
    }

    if ($Service -and -not (Test-WindowsLogonTaskSupport -Binary $binarySource)) {
        $build = if ($FromSource) { 'this source build' } else { "OpenSUI $Version" }
        $message = "Cannot use -Service with $build. Windows logon tasks are unsupported or the task preview failed. Installation unchanged. Omit -Service and run 'opensui serve' to start manually."
        if (-not $FromSource) {
            $message += " For logon task support, run '.\scripts\install.ps1 -FromSource -Service' from a compatible checkout."
        }
        throw $message
    }

    Install-FileAtomicallyWindows -Source $binarySource -Destination $installBin
    Write-Host "Installed: $installBin"

    $pathUpdated = $false
    if (-not $NoModifyPath) {
        $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
        $parts = @()
        if (-not [string]::IsNullOrWhiteSpace($userPath)) {
            $parts = @($userPath -split ';' | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
        }
        $alreadyPresent = $false
        foreach ($part in $parts) {
            if ([string]::Equals($part.TrimEnd('\'), $installDir.TrimEnd('\'), [System.StringComparison]::OrdinalIgnoreCase)) {
                $alreadyPresent = $true
                break
            }
        }
        if (-not $alreadyPresent) {
            $newPath = $(if ($parts.Count -eq 0) { $installDir } else { (@($installDir) + $parts) -join ';' })
            [Environment]::SetEnvironmentVariable('Path', $newPath, 'User')
            $pathUpdated = $true
        }
    }

    Write-Host 'Initializing OpenSUI data directory...'
    & $installBin init --no-next-steps | Out-Host
    if ($LASTEXITCODE -ne 0) {
        throw "'$installBin init' failed with exit code $LASTEXITCODE"
    }
    if ($Service) {
        Write-Host 'Registering and starting the per-user Task Scheduler logon task...'
        & $installBin service install --start | Out-Host
        if ($LASTEXITCODE -ne 0) {
            throw "Binary installed, but the Windows logon task request failed with exit code $LASTEXITCODE. Check 'opensui service status'."
        }
    }

    Write-Host ''
    Write-Host 'OpenSUI installation complete.'
    Write-Host "Binary: $installBin"
    if ($pathUpdated) {
        Write-Host 'User PATH updated. Open a new terminal before invoking opensui by name.'
    } elseif ($NoModifyPath) {
        Write-Host "PATH updates were disabled; add this directory manually: $installDir"
    }
    Write-Host ''
    Write-Host 'Next steps:'
    if ($Service) {
        Write-Host '  opensui service status'
    } else {
        Write-Host '  opensui serve'
    }
    Write-Host '  opensui link'
}

try {
    Invoke-OpenSUIInstall
} catch {
    Write-Failure $_.Exception.Message
    exit 1
} finally {
    if ($null -ne $script:TempRoot -and (Test-Path -LiteralPath $script:TempRoot)) {
        Remove-Item -LiteralPath $script:TempRoot -Recurse -Force -ErrorAction SilentlyContinue
    }
}
