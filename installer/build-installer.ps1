<#
.SYNOPSIS
Builds the Generals Online launcher installer (Inno Setup) from the Rust launcher.

.DESCRIPTION
1. cargo build --release (prototypes/rust-launcher).
2. Fetches the pinned Microsoft VC++ x86 runtime (installer/GeneralsOnline.Bundle/vc-redist-x86.pin.json)
   into artifacts/vendor/vc-x86/<version>/ and verifies size, SHA-256, SHA-512, Authenticode signer,
   file version and PE machine. A cached copy is verified again on every build.
3. For an x86_64 Launcher.exe: copies the app-local VC++ x64 runtime DLLs (msvcp140, vcruntime140,
   vcruntime140_1) from the newest Visual Studio redist folder, after checking their Microsoft signature.
4. Reads the launcher version from the built executable and runs ISCC.
5. Writes artifacts/installer/GeneralsOnlineSetup-<version>.exe, prints its SHA-256 and writes a sample
   launcher release manifest (GeneralsOnlineSetup-<version>.release.json) next to it.

All paths are relative to prototypes/rust-launcher. Nothing outside artifacts/ and target/ is written.

.PARAMETER ReleaseBaseUrl
Folder URL the Setup is published under (sample manifest only). Defaults to the folder of
launcher_updates.source_url in config/updater.settings.json; it must share that URL's origin.

.PARAMETER ReleaseNotesUrl
Optional releaseNotesUrl for the sample manifest.

.PARAMETER NoAppLocalCrt
Do not ship the VC++ x64 runtime DLLs next to Launcher.exe.

.PARAMETER SkipCargoBuild
Package the existing target/release/Launcher.exe.

.PARAMETER Sign
Placeholder hook: signs Launcher.exe before packaging and Setup afterwards with signtool, using the
certificate with -CertificateThumbprint (SHA-1, from the current user's store) and an RFC 3161
timestamp. Not required for development builds. See README.md (code signing).
#>
[CmdletBinding()]
param(
    [string]$ReleaseBaseUrl,
    [string]$ReleaseNotesUrl,
    [switch]$NoAppLocalCrt,
    [switch]$SkipCargoBuild,
    [switch]$Sign,
    [string]$CertificateThumbprint,
    [string]$TimestampUrl = 'http://timestamp.digicert.com',
    [string]$Iscc = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$project = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$repository = [IO.Path]::GetFullPath((Join-Path $project '../..'))
$artifacts = Join-Path $project 'artifacts'
$outputDir = Join-Path $artifacts 'installer'
$exe = Join-Path $project 'target/release/Launcher.exe'
$pinFile = Join-Path $repository 'installer/GeneralsOnline.Bundle/vc-redist-x86.pin.json'

function Assert-Inside([string]$Path, [string]$Root) {
    $full = [IO.Path]::GetFullPath($Path)
    if (-not $full.StartsWith($Root.TrimEnd('\', '/') + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase)) {
        throw "Refusing to write outside $Root`: $full"
    }
    $full
}

function Get-PeMachine([string]$Path) {
    $stream = [IO.File]::OpenRead($Path)
    try {
        $reader = [IO.BinaryReader]::new($stream)
        if ($reader.ReadUInt16() -ne 0x5a4d) { throw "$Path is not a PE executable." }
        $stream.Position = 0x3c
        $offset = $reader.ReadInt32()
        if ($offset -lt 0 -or $offset -gt $stream.Length - 6) { throw "Invalid PE header offset in $Path." }
        $stream.Position = $offset
        if ($reader.ReadUInt32() -ne 0x4550) { throw "Invalid PE signature in $Path." }
        $reader.ReadUInt16()
    }
    finally { $stream.Dispose() }
}

function Invoke-SignTool([string]$Path) {
    if (-not $CertificateThumbprint) { throw '-Sign needs -CertificateThumbprint.' }
    $signtool = Get-Command signtool.exe -ErrorAction SilentlyContinue
    if (-not $signtool) { throw 'signtool.exe is not on PATH (Windows SDK).' }
    & $signtool.Source sign /fd sha256 /sha1 $CertificateThumbprint /tr $TimestampUrl /td sha256 $Path
    if ($LASTEXITCODE -ne 0) { throw "signtool failed for $Path ($LASTEXITCODE)." }
}

# ---- 1. Launcher -----------------------------------------------------------------------------
if (-not $SkipCargoBuild) {
    & cargo build --release --manifest-path (Join-Path $project 'Cargo.toml')
    if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed ($LASTEXITCODE)." }
}
if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) { throw "Missing $exe." }
$machine = Get-PeMachine $exe
switch ($machine) {
    0x8664 { $archAllowed = 'x64compatible' }
    0x014c { $archAllowed = 'x86compatible' }
    default { throw ('Unsupported Launcher.exe machine type 0x{0:X4}.' -f $machine) }
}
$raw = (Get-Item -LiteralPath $exe).VersionInfo
$version = '{0}.{1}.{2}.{3}' -f $raw.FileMajorPart, $raw.FileMinorPart, $raw.FileBuildPart, $raw.FilePrivatePart
if ($version -eq '0.0.0.0') { throw 'Launcher.exe has no FileVersion resource.' }
Write-Host "Launcher.exe $version ($archAllowed)"

# ---- 2. Pinned VC++ x86 runtime (same rules as installer/GeneralsOnline.Bundle/Get-PinnedVCRuntime.ps1) ----
$pin = Get-Content -LiteralPath $pinFile -Raw | ConvertFrom-Json
if ($pin.schemaVersion -ne 1 -or $pin.architecture -ne 'x86' -or $pin.fileName -cne 'VC_redist.x86.exe' -or
    $pin.fileVersion -notmatch '^\d+\.\d+\.\d+\.\d+$') {
    throw 'Unsupported VC runtime pin metadata.'
}
$pinUrl = [uri]$pin.downloadUrl
if ($pinUrl.Scheme -cne 'https' -or $pinUrl.Host -cne 'download.visualstudio.microsoft.com') {
    throw 'The pinned payload must use the official Microsoft HTTPS download host.'
}
$vendorDir = Assert-Inside (Join-Path $artifacts "vendor/vc-x86/$($pin.fileVersion)") $project
$vcRedist = Join-Path $vendorDir $pin.fileName

function Assert-PinnedPayload([string]$Path) {
    $file = Get-Item -LiteralPath $Path
    if ($file.Length -ne $pin.size -or
        (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -cne $pin.sha256 -or
        (Get-FileHash -LiteralPath $Path -Algorithm SHA512).Hash -cne $pin.sha512) {
        throw 'VC runtime bytes do not match the committed size and hash pin. No automatic pin refresh is allowed.'
    }
    $signature = Get-AuthenticodeSignature -LiteralPath $Path
    if ($signature.Status -ne 'Valid' -or $null -eq $signature.SignerCertificate -or
        $signature.SignerCertificate.Subject -cne $pin.signerSubject -or
        $signature.SignerCertificate.Thumbprint -cne $pin.signerThumbprint) {
        throw "VC runtime Microsoft Authenticode verification failed: $($signature.Status)."
    }
    if ($file.VersionInfo.FileVersion -cne $pin.fileVersion) {
        throw 'VC runtime file version does not match the committed pin.'
    }
    if ((Get-PeMachine $Path) -ne 0x14c) { throw 'VC runtime must be an x86 PE executable.' }
}

if (-not (Test-Path -LiteralPath $vcRedist -PathType Leaf)) {
    [IO.Directory]::CreateDirectory($vendorDir) | Out-Null
    $temporary = Join-Path $vendorDir ([guid]::NewGuid().ToString('N') + '.download')
    try {
        # The repository-level cache of the Burn build holds the same pinned bytes; reuse it if present.
        $seed = Join-Path $repository "artifacts/installer/vendor/vc-x86/$($pin.fileVersion)/$($pin.fileName)"
        if (Test-Path -LiteralPath $seed -PathType Leaf) {
            Copy-Item -LiteralPath $seed -Destination $temporary
        }
        else {
            & curl.exe --fail --location --proto '=https' --proto-redir '=https' --output $temporary $pin.downloadUrl
            if ($LASTEXITCODE -ne 0) { throw "Pinned VC runtime download failed with curl exit code $LASTEXITCODE." }
        }
        Assert-PinnedPayload $temporary
        Move-Item -LiteralPath $temporary -Destination $vcRedist
    }
    finally {
        if (Test-Path -LiteralPath $temporary) { Remove-Item -LiteralPath $temporary }
    }
}
Assert-PinnedPayload $vcRedist
$vcVersion = [version]$pin.fileVersion
Write-Host "Verified Microsoft VC++ x86 runtime $($pin.fileVersion): $vcRedist"

# ---- 3. App-local VC++ x64 runtime for an x86_64 launcher -----------------------------------
$appLocalCrt = ''
if ($archAllowed -eq 'x64compatible' -and -not $NoAppLocalCrt) {
    $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    if (-not (Test-Path -LiteralPath $vswhere)) { throw 'vswhere.exe not found; install Visual Studio C++ build tools or pass -NoAppLocalCrt.' }
    $candidates = foreach ($install in (& $vswhere -all -products '*' -property installationPath)) {
        $redist = Join-Path $install 'VC/Redist/MSVC'
        if (Test-Path -LiteralPath $redist) {
            foreach ($dir in Get-ChildItem -LiteralPath $redist -Directory) {
                $crt = Get-ChildItem -LiteralPath (Join-Path $dir.FullName 'x64') -Directory -Filter 'Microsoft.VC*.CRT' -ErrorAction SilentlyContinue |
                    Select-Object -First 1
                $parsed = $null
                if ($crt -and (Test-Path -LiteralPath (Join-Path $crt.FullName 'vcruntime140.dll')) -and [version]::TryParse($dir.Name, [ref]$parsed)) {
                    [pscustomobject]@{ Version = $parsed; Path = $crt.FullName }
                }
            }
        }
    }
    $best = $candidates | Sort-Object Version -Descending | Select-Object -First 1
    if (-not $best) { throw 'No Visual Studio x64 CRT redist folder found; install the MSVC x64 tools or pass -NoAppLocalCrt.' }
    $appLocalCrt = Assert-Inside (Join-Path $artifacts "vendor/crt-x64/$($best.Version)") $project
    [IO.Directory]::CreateDirectory($appLocalCrt) | Out-Null
    foreach ($name in 'msvcp140.dll', 'vcruntime140.dll', 'vcruntime140_1.dll') {
        $source = Join-Path $best.Path $name
        $signature = Get-AuthenticodeSignature -LiteralPath $source
        if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch '(^|, )O=Microsoft Corporation(,|$)') {
            throw "$source is not a valid Microsoft-signed file ($($signature.Status))."
        }
        if ((Get-PeMachine $source) -ne 0x8664) { throw "$source is not an x64 DLL." }
        Copy-Item -LiteralPath $source -Destination (Join-Path $appLocalCrt $name) -Force
    }
    Write-Host "App-local VC++ x64 runtime $($best.Version): $($best.Path)"
}

# ---- 4. Inno Setup ---------------------------------------------------------------------------
if (-not (Test-Path -LiteralPath $Iscc -PathType Leaf)) { throw "ISCC.exe not found at $Iscc (Inno Setup 6.6 or newer)." }
if ($Sign) { Invoke-SignTool $exe }
[IO.Directory]::CreateDirectory((Assert-Inside $outputDir $project)) | Out-Null
$defines = @(
    "/DSourceDir=$(Split-Path -Parent $exe)",
    "/DAppVersion=$version",
    "/DOutputDir=$outputDir",
    "/DVcRedist=$vcRedist",
    "/DVcMajor=$($vcVersion.Major)",
    "/DVcMinor=$($vcVersion.Minor)",
    "/DVcBuild=$($vcVersion.Build)",
    "/DArchAllowed=$archAllowed"
)
if ($appLocalCrt) { $defines += "/DAppLocalCrt=$appLocalCrt" }
& $Iscc /Qp @defines (Join-Path $PSScriptRoot 'GeneralsOnline.iss')
if ($LASTEXITCODE -ne 0) { throw "ISCC failed ($LASTEXITCODE)." }
$setup = Join-Path $outputDir "GeneralsOnlineSetup-$version.exe"
if (-not (Test-Path -LiteralPath $setup -PathType Leaf)) { throw "ISCC did not produce $setup." }
if ($Sign) { Invoke-SignTool $setup }

# ---- 5. Hash and sample release manifest -----------------------------------------------------
$file = Get-Item -LiteralPath $setup
$sha256 = (Get-FileHash -LiteralPath $setup -Algorithm SHA256).Hash
$sha512 = (Get-FileHash -LiteralPath $setup -Algorithm SHA512).Hash
$settings = Get-Content -LiteralPath (Join-Path $project 'config/updater.settings.json') -Raw | ConvertFrom-Json
$source = [uri]$settings.launcher_updates.source_url
if (-not $ReleaseBaseUrl) { $ReleaseBaseUrl = [uri]::new($source, '.').AbsoluteUri }
if (-not $ReleaseBaseUrl.EndsWith('/')) { $ReleaseBaseUrl += '/' }
$setupUrl = [uri]::new([uri]$ReleaseBaseUrl, [uri]::EscapeDataString($file.Name))
if ($setupUrl.GetLeftPart([UriPartial]::Authority) -ne $source.GetLeftPart([UriPartial]::Authority)) {
    Write-Warning "The Setup URL $setupUrl does not share the origin of $source; the launcher would refuse this manifest."
}
$manifest = [ordered]@{
    schemaVersion = 1
    version       = $version
    fileName      = $file.Name
    url           = $setupUrl.AbsoluteUri
    size          = $file.Length
    sha256        = $sha256
    sha512        = $sha512
}
if ($ReleaseNotesUrl) { $manifest.releaseNotesUrl = $ReleaseNotesUrl }
$manifestPath = Join-Path $outputDir "GeneralsOnlineSetup-$version.release.json"
[IO.File]::WriteAllText($manifestPath, ($manifest | ConvertTo-Json) + "`n", [Text.UTF8Encoding]::new($false))

Write-Host ''
Write-Host "Setup:    $setup"
Write-Host "Size:     $($file.Length) bytes"
Write-Host "SHA-256:  $sha256"
Write-Host "Manifest: $manifestPath (publish as $source)"
