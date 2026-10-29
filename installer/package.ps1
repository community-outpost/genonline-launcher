<#
.SYNOPSIS
Packages the Generals Online launcher: NSIS Setup (cargo-packager), updater signature and release manifest.

.DESCRIPTION
1. cargo build --release (prototypes/rust-launcher), unless -SkipCargoBuild.
2. Fetches the pinned Microsoft VC++ x86 runtime (installer/GeneralsOnline.Bundle/vc-redist-x86.pin.json)
   into artifacts/vendor/vc-x86/<version>/ and verifies size, SHA-256, SHA-512, Authenticode signer,
   file version and PE machine. A cached copy is verified again on every run.
3. Runs `cargo packager --release` (configuration: [package.metadata.packager] in Cargo.toml). The
   NSIS include installer/nsis/preinstall.nsh embeds the verified runtime; this script passes it
   through GO_VC_REDIST_* environment variables.
4. Renames the Setup to GeneralsOnlineSetup-<version>.exe, signs it for the self-update with the
   updater private key (`cargo packager signer sign`) and writes installer-release.json, the release
   manifest cargo-packager-updater reads (see installer/README.md).
5. Prints sizes and SHA-256 hashes.

Output: artifacts/installer/ (gitignored). Nothing outside artifacts/ and target/ is written.

.PARAMETER PrivateKey
Path of the updater private key. Default: $env:CARGO_PACKAGER_SIGN_PRIVATE_KEY (a path or the key text),
else %USERPROFILE%\.generalsonline-signing\updater.key. The key password, if any, is read from
$env:CARGO_PACKAGER_SIGN_PRIVATE_KEY_PASSWORD. The key must match installer/updater.key.pub (the
public key compiled into the launcher).

.PARAMETER NoUpdaterSignature
Build Setup only (no .sig, no manifest). The result cannot be used for a self-update.

.PARAMETER ReleaseBaseUrl
Folder URL Setup is published under (manifest only). Defaults to the folder of
launcher_updates.source_url in config/updater.settings.json; it must share that URL's origin.

.PARAMETER Notes
Release notes text for the manifest.

.PARAMETER Jobs
Parallel cargo jobs (LLVM can run out of memory at full parallelism). Default 4.

.PARAMETER SkipCargoBuild
Package the existing target/release/Launcher.exe.
#>
[CmdletBinding()]
param(
    [string]$PrivateKey,
    [switch]$NoUpdaterSignature,
    [string]$ReleaseBaseUrl,
    [string]$Notes,
    [int]$Jobs = 4,
    [switch]$SkipCargoBuild
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$project = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$repository = [IO.Path]::GetFullPath((Join-Path $project '../..'))
$artifacts = Join-Path $project 'artifacts'
$outputDir = Join-Path $artifacts 'installer'
$exe = Join-Path $project 'target/release/Launcher.exe'
$pinFile = Join-Path $repository 'installer/GeneralsOnline.Bundle/vc-redist-x86.pin.json'
$publicKeyFile = Join-Path $PSScriptRoot 'updater.key.pub'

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

function Invoke-Native([string]$What, [scriptblock]$Command) {
    & $Command
    if ($LASTEXITCODE -ne 0) { throw "$What failed ($LASTEXITCODE)." }
}

# ---- 1. Launcher -----------------------------------------------------------------------------
$env:CARGO_BUILD_JOBS = "$Jobs"
if (-not $SkipCargoBuild) {
    Invoke-Native 'cargo build --release' { cargo build --release -j $Jobs --manifest-path (Join-Path $project 'Cargo.toml') }
}
if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) { throw "Missing $exe." }
if ((Get-PeMachine $exe) -ne 0x8664) { throw 'Launcher.exe must be an x86_64 executable (the NSIS Setup is built for x64).' }
$raw = (Get-Item -LiteralPath $exe).VersionInfo
$exeVersion = '{0}.{1}.{2}' -f $raw.FileMajorPart, $raw.FileMinorPart, $raw.FileBuildPart
$cargo = Get-Content -LiteralPath (Join-Path $project 'Cargo.toml') -Raw
if ($cargo -notmatch '(?m)^version = "(\d+\.\d+\.\d+)"') { throw 'Cargo.toml has no package version.' }
$version = $Matches[1]
if ($exeVersion -ne $version -or $raw.FilePrivatePart -ne 0) {
    throw "Launcher.exe FileVersion $($raw.FileVersion) does not match the Cargo.toml version $version (rebuild without -SkipCargoBuild)."
}
$crt = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($exe))
if ($crt -match '(?i)(vcruntime140(_1)?|msvcp140)\.dll') {
    throw "Launcher.exe imports $($Matches[0]): the static CRT (.cargo/config.toml) is not in effect."
}
Write-Host "Launcher.exe $version (x86_64, no CRT DLL imports)"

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

# ---- 3. cargo-packager (NSIS) ----------------------------------------------------------------
if (-not (Get-Command cargo-packager -ErrorAction SilentlyContinue)) {
    throw 'cargo-packager is not installed: cargo install cargo-packager --locked'
}
[IO.Directory]::CreateDirectory((Assert-Inside $outputDir $project)) | Out-Null
$produced = Join-Path $outputDir "Launcher_${version}_x64-setup.exe"
$setup = Join-Path $outputDir "GeneralsOnlineSetup-$version.exe"
foreach ($stale in @($produced, $setup, "$setup.sig", (Join-Path $outputDir 'installer-release.json'))) {
    if (Test-Path -LiteralPath $stale) { Remove-Item -LiteralPath $stale }
}
$env:GO_NSIS_DIR = Join-Path $PSScriptRoot 'nsis'
$env:GO_VC_REDIST_X86 = $vcRedist
$env:GO_VC_REDIST_MAJOR = "$($vcVersion.Major)"
$env:GO_VC_REDIST_MINOR = "$($vcVersion.Minor)"
$env:GO_VC_REDIST_BLD = "$($vcVersion.Build)"
Push-Location $project
try {
    Invoke-Native 'cargo packager' { cargo packager --release --formats nsis }
}
finally { Pop-Location }
if (-not (Test-Path -LiteralPath $produced -PathType Leaf)) { throw "cargo-packager did not produce $produced." }
Move-Item -LiteralPath $produced -Destination $setup

# ---- 4. Updater signature and release manifest ----------------------------------------------
$file = Get-Item -LiteralPath $setup
$sha256 = (Get-FileHash -LiteralPath $setup -Algorithm SHA256).Hash
Write-Host ''
Write-Host "Setup:    $setup"
Write-Host "Size:     $($file.Length) bytes"
Write-Host "SHA-256:  $sha256"

if ($NoUpdaterSignature) {
    Write-Warning 'Updater signature skipped (-NoUpdaterSignature): this Setup cannot be offered as a self-update.'
    return
}

if (-not $PrivateKey) { $PrivateKey = $env:CARGO_PACKAGER_SIGN_PRIVATE_KEY }
if (-not $PrivateKey) { $PrivateKey = Join-Path $env:USERPROFILE '.generalsonline-signing\updater.key' }
if (-not (Test-Path -LiteralPath $PrivateKey -PathType Leaf)) {
    throw "Updater private key not found: $PrivateKey. Pass -PrivateKey or set CARGO_PACKAGER_SIGN_PRIVATE_KEY (installer/README.md, 'Updater signing key')."
}
# The packager's signer reads the key from -k; the environment copy must not be a second source.
Remove-Item Env:CARGO_PACKAGER_SIGN_PRIVATE_KEY -ErrorAction SilentlyContinue
Invoke-Native 'cargo packager signer sign' { cargo packager signer sign --private-key $PrivateKey $setup }
$signatureFile = "$setup.sig"
if (-not (Test-Path -LiteralPath $signatureFile -PathType Leaf)) { throw "The signer did not write $signatureFile." }
$signature = (Get-Content -LiteralPath $signatureFile -Raw).Trim()

# The key must match the public key compiled into the launcher, or no installed launcher would accept
# the update. Both are minisign texts (base64 of "untrusted comment" + base64 payload); bytes 2..9 of
# the payload are the key id.
function Get-MinisignKeyId([string]$Base64Text) {
    $lines = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($Base64Text)).Split("`n")
    $payload = [Convert]::FromBase64String($lines[1].Trim())
    [BitConverter]::ToString($payload, 2, 8)
}
$publicKey = (Get-Content -LiteralPath $publicKeyFile -Raw).Trim()
if ((Get-MinisignKeyId $publicKey) -ne (Get-MinisignKeyId $signature)) {
    throw "The updater private key $PrivateKey does not match installer/updater.key.pub (key id $(Get-MinisignKeyId $publicKey))."
}
Write-Host "Key id:      $(Get-MinisignKeyId $publicKey)"

$settings = Get-Content -LiteralPath (Join-Path $project 'config/updater.settings.json') -Raw | ConvertFrom-Json
$source = [uri]$settings.launcher_updates.source_url
if (-not $ReleaseBaseUrl) { $ReleaseBaseUrl = [uri]::new($source, '.').AbsoluteUri }
if (-not $ReleaseBaseUrl.EndsWith('/')) { $ReleaseBaseUrl += '/' }
$setupUrl = [uri]::new([uri]$ReleaseBaseUrl, [uri]::EscapeDataString($file.Name))
if ($setupUrl.GetLeftPart([UriPartial]::Authority) -ne $source.GetLeftPart([UriPartial]::Authority)) {
    Write-Warning "The Setup URL $setupUrl does not share the origin of $source; the launcher would refuse this manifest."
}
if (-not $Notes) { $Notes = "Generals Online launcher $version" }
$manifest = [ordered]@{
    version  = $version
    notes    = $Notes
    pub_date = [DateTime]::UtcNow.ToString("yyyy-MM-dd'T'HH:mm:ss'Z'")
    platforms = [ordered]@{
        'windows-x86_64' = [ordered]@{
            url       = $setupUrl.AbsoluteUri
            signature = $signature
            format    = 'nsis'
        }
    }
}
$manifestPath = Join-Path $outputDir 'installer-release.json'
[IO.File]::WriteAllText($manifestPath, ($manifest | ConvertTo-Json -Depth 5) + "`n", [Text.UTF8Encoding]::new($false))

Write-Host "Signature:   $signatureFile"
Write-Host "Manifest:    $manifestPath (publish as $source)"
