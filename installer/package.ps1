<#
.SYNOPSIS
Packages a Generals Online launcher release: the signed GenOnlineLauncher-<version>.exe and the
release manifest the launcher's required self-update reads.

.DESCRIPTION
1. Builds the release launcher for i686-win7-windows-msvc (one 32-bit build for Windows 7 to 11, 32- and
   64-bit; a tier-3 target, so the pinned nightly -Toolchain with -Z build-std), unless
   -SkipCargoBuild, and checks that no static import names a DLL Windows 7 lacks (installer/README.md,
   "Windows 7") and that the PE version equals the Cargo version.
2. Copies it to artifacts/installer/GenOnlineLauncher-<version>.exe, the release payload. With
   -Authenticode that copy is signed with Certum (target/ stays unsigned).
3. Signs the payload's final bytes with the updater private key (`cargo packager signer sign`) and
   writes installer-release.json last: platforms.windows-i686 with format "exe" (installer/README.md,
   "Release manifest").
4. Prints size and SHA-256.

With -Setup it also builds an unsigned development NSIS Setup (cargo-packager); releases do not
publish one.

Output: artifacts/installer/ (gitignored). Nothing outside artifacts/ and target/ is written.

.PARAMETER PrivateKey
Path of the updater private key. Default: $env:CARGO_PACKAGER_SIGN_PRIVATE_KEY (a path or the key text),
else %USERPROFILE%\.generalsonline-signing\updater.key. The key password, if any, is read from
$env:CARGO_PACKAGER_SIGN_PRIVATE_KEY_PASSWORD. The key must match installer/updater.key.pub (the
public key compiled into the launcher).

.PARAMETER NoUpdaterSignature
Build the payload only (no .sig, no manifest). The result cannot be used for a self-update.

.PARAMETER ReleaseBaseUrl
Folder URL the payload is published under (manifest only). Defaults to the folder of
launcher_updates.source_url in config/updater.settings.json; the launcher only accepts that URL's
origin, so another origin is for a sandbox manifest (GO_LAUNCHER_SELF_UPDATE_URL) only.

.PARAMETER Notes
Release notes text for the manifest.

.PARAMETER Jobs
Parallel cargo jobs (LLVM can run out of memory at full parallelism). Default 4.

.PARAMETER SkipCargoBuild
Package the existing target/i686-win7-windows-msvc/release/GenOnlineLauncher.exe.

.PARAMETER Toolchain
The pinned nightly toolchain for the Windows 7 target. Default nightly-2026-11-07 (rustup toolchain
install nightly-2026-11-07 --profile minimal --component rust-src).

.PARAMETER Authenticode
Authenticode-sign the payload with Certum SimplySign through ssign (installer/README.md, "Release").
After the build the script asks for the one-time code of the SimplySign app. The signature must
verify, carry a timestamp and -PublisherCertificateSha256. Requires the updater signature; not
combinable with -Setup.

.PARAMETER Setup
Also build an unsigned development NSIS Setup, artifacts/installer/GeneralsOnlineSetup-<version>.exe
(configuration: [package.metadata.packager] in Cargo.toml and installer/nsis/installer.nsi). Needs
7-Zip, which checks that Setup carries the built launcher. Not part of a release.

.PARAMETER Ssign
Path of ssign. Default: ssign on PATH.

.PARAMETER CertumEmail
The SimplySign account e-mail. Default: $env:CERTUM_EMAIL.

.PARAMETER PublisherCertificateSha256
SHA-256 of the Certum code signing certificate every signature must carry. Default:
$env:GO_PUBLISHER_CERT_SHA256.
#>
[CmdletBinding()]
param(
    [string]$PrivateKey,
    [switch]$NoUpdaterSignature,
    [string]$ReleaseBaseUrl,
    [string]$Notes,
    [int]$Jobs = 4,
    [switch]$SkipCargoBuild,
    [string]$Toolchain = 'nightly-2026-11-07',
    [switch]$Authenticode,
    [string]$Ssign,
    [string]$CertumEmail,
    [string]$PublisherCertificateSha256,
    [switch]$Setup
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$project = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$artifacts = Join-Path $project 'artifacts'
$outputDir = Join-Path $artifacts 'installer'
$target = 'i686-win7-windows-msvc'
$binaries = Join-Path $project "target/$target/release"
$exe = Join-Path $binaries 'GenOnlineLauncher.exe'
# Static imports of these DLLs stop Windows 7 from loading the launcher: Windows 8+ DLLs (the
# wrong target), and the ones build.rs delay-loads for src/win7_compat.rs.
$win7MissingDlls = @('api-ms-win-core-synch-l1-2-0.dll', 'bcryptprimitives.dll', 'combase.dll',
    'api-ms-win-core-winrt-error-l1-1-0.dll', 'user32.dll')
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

# Names of the DLLs in the PE import directory (static imports only, not delay-loaded ones).
function Get-PeStaticImportDlls([string]$Path) {
    $bytes = [IO.File]::ReadAllBytes($Path)
    $pe = [BitConverter]::ToInt32($bytes, 0x3c)
    $sectionCount = [BitConverter]::ToUInt16($bytes, $pe + 6)
    $optional = $pe + 24
    $is64 = [BitConverter]::ToUInt16($bytes, $optional) -eq 0x20b
    $directories = $optional + $(if ($is64) { 112 } else { 96 })
    $sections = $optional + [BitConverter]::ToUInt16($bytes, $pe + 20)
    function Get-Offset([uint32]$Rva) {
        for ($i = 0; $i -lt $sectionCount; $i++) {
            $header = $sections + 40 * $i
            $va = [BitConverter]::ToUInt32($bytes, $header + 12)
            $size = [Math]::Max([BitConverter]::ToUInt32($bytes, $header + 8), [BitConverter]::ToUInt32($bytes, $header + 16))
            if ($Rva -ge $va -and $Rva -lt $va + $size) { return $Rva - $va + [BitConverter]::ToUInt32($bytes, $header + 20) }
        }
        throw "RVA $Rva is outside the sections of $Path."
    }
    $descriptor = Get-Offset ([BitConverter]::ToUInt32($bytes, $directories + 8))
    while ($true) {
        $nameRva = [BitConverter]::ToUInt32($bytes, $descriptor + 12)
        if ($nameRva -eq 0) { break }
        $start = Get-Offset $nameRva
        $end = [Array]::IndexOf($bytes, [byte]0, [int]$start)
        [Text.Encoding]::ASCII.GetString($bytes, $start, $end - $start)
        $descriptor += 20
    }
}

function Invoke-Native([string]$What, [scriptblock]$Command) {
    & $Command
    if ($LASTEXITCODE -ne 0) { throw "$What failed ($LASTEXITCODE)." }
}

# Minisign texts (updater.key.pub, *.sig) are base64 of "untrusted comment" + a base64 payload;
# bytes 2..9 of the payload are the key id.
function Get-MinisignKeyId([string]$Base64Text) {
    $lines = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($Base64Text)).Split("`n")
    $payload = [Convert]::FromBase64String($lines[1].Trim())
    [BitConverter]::ToString($payload, 2, 8)
}

# Signs $File with the updater key and returns the signature text. The key must match the public key
# compiled into the launcher, or no installed launcher would accept the update.
function New-UpdaterSignature([string]$File) {
    $signatureFile = "$File.sig"
    if (Test-Path -LiteralPath $signatureFile) { Remove-Item -LiteralPath $signatureFile }
    # Out-Host: the signer's output must not become part of the returned signature.
    Invoke-Native 'cargo packager signer sign' { cargo packager signer sign --private-key $PrivateKey $File | Out-Host }
    if (-not (Test-Path -LiteralPath $signatureFile -PathType Leaf)) { throw "The signer did not write $signatureFile." }
    $signature = (Get-Content -LiteralPath $signatureFile -Raw).Trim()
    $publicKey = (Get-Content -LiteralPath $publicKeyFile -Raw).Trim()
    if ((Get-MinisignKeyId $publicKey) -ne (Get-MinisignKeyId $signature)) {
        throw "The updater private key $PrivateKey does not match installer/updater.key.pub (key id $(Get-MinisignKeyId $publicKey))."
    }
    $signature
}

# Authenticode: a valid, timestamped signature by the pinned certificate.
function Assert-Authenticode([string]$File) {
    $signature = Get-AuthenticodeSignature -LiteralPath $File
    if ($signature.Status -ne 'Valid' -or $null -eq $signature.SignerCertificate) {
        throw "$File has no valid Authenticode signature ($($signature.Status): $($signature.StatusMessage))."
    }
    $hash = $signature.SignerCertificate.GetCertHashString([Security.Cryptography.HashAlgorithmName]::SHA256)
    if ($hash -ine $PublisherCertificateSha256) {
        throw "$File is signed by $($signature.SignerCertificate.Subject) (SHA-256 $hash), not the pinned publisher certificate."
    }
    if ($null -eq $signature.TimeStamperCertificate) { throw "$File carries no timestamp: the signature would expire with the certificate." }
    Write-Host "Authenticode OK: $(Split-Path -Leaf $File) ($($signature.SignerCertificate.Subject))"
}

function Invoke-Ssign([string]$File) {
    Invoke-Native "ssign $File" { & $Ssign -n 'Generals Online' -u 'https://www.playgenerals.online' $File }
}

# ---- 0. Inputs ---------------------------------------------------------------------------------
if ($Authenticode) {
    if ($NoUpdaterSignature) { throw '-Authenticode builds a release and needs the updater signature: drop -NoUpdaterSignature.' }
    if ($Setup) { throw '-Setup builds an unsigned development Setup; a release publishes only the signed exe: drop -Setup.' }
    if (-not $Ssign) { $Ssign = Get-Command ssign -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1 | ForEach-Object Source }
    if (-not $Ssign -or -not (Test-Path -LiteralPath $Ssign -PathType Leaf)) { throw 'ssign was not found: install it (installer/README.md, "Release") or pass -Ssign.' }
    $Ssign = [IO.Path]::GetFullPath($Ssign)
    if (-not $CertumEmail) { $CertumEmail = $env:CERTUM_EMAIL }
    if (-not $CertumEmail) { throw 'Pass -CertumEmail or set CERTUM_EMAIL (the SimplySign account).' }
    if (-not $PublisherCertificateSha256) { $PublisherCertificateSha256 = $env:GO_PUBLISHER_CERT_SHA256 }
    if ($PublisherCertificateSha256 -notmatch '^[0-9A-Fa-f]{64}$') { throw 'Pass -PublisherCertificateSha256 or set GO_PUBLISHER_CERT_SHA256 (64 hex digits).' }
}
if (-not $NoUpdaterSignature) {
    if (-not $PrivateKey) { $PrivateKey = $env:CARGO_PACKAGER_SIGN_PRIVATE_KEY }
    if (-not $PrivateKey) { $PrivateKey = Join-Path $env:USERPROFILE '.generalsonline-signing\updater.key' }
    if (-not (Test-Path -LiteralPath $PrivateKey -PathType Leaf)) {
        throw "Updater private key not found: $PrivateKey. Pass -PrivateKey or set CARGO_PACKAGER_SIGN_PRIVATE_KEY (installer/README.md, 'Updater signing key')."
    }
    # The packager's signer reads the key from -k; the environment copy must not be a second source.
    Remove-Item Env:CARGO_PACKAGER_SIGN_PRIVATE_KEY -ErrorAction SilentlyContinue
}
# cargo-packager signs for the updater and builds the development Setup.
if ((-not $NoUpdaterSignature -or $Setup) -and -not (Get-Command cargo-packager -ErrorAction SilentlyContinue)) {
    throw 'cargo-packager is not installed: cargo install cargo-packager --locked'
}
[IO.Directory]::CreateDirectory((Assert-Inside $outputDir $project)) | Out-Null
if (-not $NoUpdaterSignature) {
    # A wrong updater key fails here, before the build and before any Certum signature is spent.
    $probe = Join-Path $outputDir 'updater-key-probe.txt'
    [IO.File]::WriteAllText($probe, 'Generals Online updater key probe')
    try { New-UpdaterSignature $probe | Out-Null }
    finally { Remove-Item -LiteralPath $probe, "$probe.sig" -ErrorAction SilentlyContinue }
}

# ---- 1. Launcher -----------------------------------------------------------------------------
$env:CARGO_BUILD_JOBS = "$Jobs"
if (-not $SkipCargoBuild) {
    # From the project folder: cargo reads .cargo/config.toml (static CRT) relative to the current
    # directory, not to --manifest-path.
    Push-Location $project
    try {
        Invoke-Native "cargo +$Toolchain build --release --target $target" {
            cargo "+$Toolchain" build --release -j $Jobs -Z build-std=std,panic_abort --target $target
        }
    }
    finally { Pop-Location }
}
if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) { throw "Missing $exe." }
if ((Get-PeMachine $exe) -ne 0x14c) { throw 'GenOnlineLauncher.exe must be a 32-bit x86 executable (one build for Windows 7 to 11, 32- and 64-bit).' }
$cargo = Get-Content -LiteralPath (Join-Path $project 'Cargo.toml') -Raw
if ($cargo -notmatch '(?m)^version = "(\d+\.\d+\.\d+)"') { throw 'Cargo.toml has no package version.' }
$version = $Matches[1]

# The launcher binds the offered version to the PE product version of the signed exe, so both PE
# versions must be the Cargo version (build.rs stamps them).
function Assert-PeVersion([string]$File) {
    $info = (Get-Item -LiteralPath $File).VersionInfo
    $fileVersion = '{0}.{1}.{2}.{3}' -f $info.FileMajorPart, $info.FileMinorPart, $info.FileBuildPart, $info.FilePrivatePart
    $product = '{0}.{1}.{2}.{3}' -f $info.ProductMajorPart, $info.ProductMinorPart, $info.ProductBuildPart, $info.ProductPrivatePart
    if ($fileVersion -ne "$version.0" -or $product -ne "$version.0") {
        throw "$(Split-Path -Leaf $File) has FileVersion $fileVersion and ProductVersion $product, not the Cargo.toml version $version.0 (rebuild without -SkipCargoBuild)."
    }
}
Assert-PeVersion $exe
$crt = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($exe))
if ($crt -match '(?i)(vcruntime140(_1)?|msvcp140)\.dll') {
    throw "GenOnlineLauncher.exe imports $($Matches[0]): the static CRT (.cargo/config.toml) is not in effect."
}
$blocking = @(Get-PeStaticImportDlls $exe | Where-Object { $win7MissingDlls -contains $_.ToLowerInvariant() })
if ($blocking) {
    throw "GenOnlineLauncher.exe statically imports $($blocking -join ', '), so Windows 7 cannot load it (build for $target with build.rs's delay-loading)."
}
Write-Host "GenOnlineLauncher.exe $version (x86, no CRT DLL imports, loadable on Windows 7)"

$payload = Join-Path $outputDir "GenOnlineLauncher-$version.exe"
$manifestPath = Join-Path $outputDir 'installer-release.json'
$produced = Join-Path $outputDir "GenOnlineLauncher_${version}_x86-setup.exe"
$devSetup = Join-Path $outputDir "GeneralsOnlineSetup-$version.exe"
foreach ($stale in @($payload, "$payload.sig", $manifestPath, $produced, $devSetup)) {
    if (Test-Path -LiteralPath $stale) { Remove-Item -LiteralPath $stale }
}

# ---- 2. The payload, Authenticode-signed with -Authenticode -----------------------------------
Copy-Item -LiteralPath $exe -Destination $payload
if ($Authenticode) {
    $code = Read-Host 'Certum SimplySign one-time code (6 digits)'
    if ($code -notmatch '^\s*\d{6}\s*$') { throw 'The one-time code must be 6 digits.' }
    $env:CERTUM_EMAIL = $CertumEmail
    $env:CERTUM_TOKEN = $code.Trim()
    # ssign logs in with the code at once: it expires in about 30 s.
    try { Invoke-Ssign $payload }
    finally { Remove-Item Env:CERTUM_TOKEN -ErrorAction SilentlyContinue }
    Assert-Authenticode $payload
}
Assert-PeVersion $payload

# ---- 2b. Development Setup (-Setup), unsigned ------------------------------------------------
if ($Setup) {
    $sevenZip = @(Get-Command 7z -CommandType Application -ErrorAction SilentlyContinue | ForEach-Object Source) +
        @(Join-Path $env:ProgramFiles '7-Zip' '7z.exe') | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
    if (-not $sevenZip) { throw '7-Zip (7z.exe) is required to check the launcher inside Setup: install it or put 7z on PATH.' }
    # cargo-packager takes the launcher from <target dir>/<target>/release and ignores --binaries-dir.
    Push-Location $project
    try { Invoke-Native 'cargo packager' { cargo packager --release --formats nsis --target $target } }
    finally { Pop-Location }
    if (-not (Test-Path -LiteralPath $produced -PathType Leaf)) { throw "cargo-packager did not produce $produced." }
    Move-Item -LiteralPath $produced -Destination $devSetup
    # Setup must carry exactly the launcher that was built: extract it and compare.
    $check = Assert-Inside (Join-Path $outputDir 'setup-check') $project
    if (Test-Path -LiteralPath $check) { Remove-Item -LiteralPath $check -Recurse -Force }
    try {
        & $sevenZip x -y "-o$check" $devSetup 'GenOnlineLauncher.exe' | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "7-Zip could not read $devSetup ($LASTEXITCODE)." }
        $inside = Join-Path $check 'GenOnlineLauncher.exe'
        if (-not (Test-Path -LiteralPath $inside -PathType Leaf) -or
            (Get-FileHash -LiteralPath $inside).Hash -ne (Get-FileHash -LiteralPath $exe).Hash) {
            throw "Setup does not contain $exe (cargo-packager packaged another launcher)."
        }
    }
    finally { Remove-Item -LiteralPath $check -Recurse -Force -ErrorAction SilentlyContinue }
    Write-Host "Development Setup (unsigned, not for release): $devSetup"
}

# ---- 3. Updater signature and release manifest ----------------------------------------------
# The updater signature covers the final bytes, so it comes after the Authenticode signature.
$file = Get-Item -LiteralPath $payload
$sha256 = (Get-FileHash -LiteralPath $payload -Algorithm SHA256).Hash
Write-Host ''
Write-Host "Launcher: $payload"
Write-Host "Size:     $($file.Length) bytes"
Write-Host "SHA-256:  $sha256"

if ($NoUpdaterSignature) {
    Write-Warning 'Updater signature skipped (-NoUpdaterSignature): this exe cannot be offered as a self-update.'
    return
}

$signature = New-UpdaterSignature $payload
Write-Host "Key id:   $(Get-MinisignKeyId $signature)"

$settings = Get-Content -LiteralPath (Join-Path $project 'config/updater.settings.json') -Raw | ConvertFrom-Json
$source = [uri]$settings.launcher_updates.source_url
if (-not $ReleaseBaseUrl) { $ReleaseBaseUrl = [uri]::new($source, '.').AbsoluteUri }
if (-not $ReleaseBaseUrl.EndsWith('/')) { $ReleaseBaseUrl += '/' }
$payloadUrl = [uri]::new([uri]$ReleaseBaseUrl, [uri]::EscapeDataString($file.Name))
# The launcher rejects an exe URL with credentials, a query or a fragment, or off the manifest's origin.
if ($payloadUrl.UserInfo -or $payloadUrl.Query -or $payloadUrl.Fragment -or $payloadUrl.Scheme -notin 'https', 'http') {
    throw "The launcher URL $payloadUrl must be http(s) without credentials, query or fragment."
}
if ($payloadUrl.GetLeftPart([UriPartial]::Authority) -ne $source.GetLeftPart([UriPartial]::Authority)) {
    Write-Warning "The launcher URL $payloadUrl does not share the origin of $source; only a sandbox manifest on that origin can offer it."
}
if (-not $Notes) { $Notes = "Generals Online launcher $version" }
$manifest = [ordered]@{
    version   = $version
    notes     = $Notes
    pub_date  = [DateTime]::UtcNow.ToString("yyyy-MM-dd'T'HH:mm:ss'Z'")
    platforms = [ordered]@{
        'windows-i686' = [ordered]@{
            url       = $payloadUrl.AbsoluteUri
            signature = $signature
            format    = 'exe'
        }
    }
}
# Written last: a manifest on disk always describes the finished payload.
[IO.File]::WriteAllText($manifestPath, ($manifest | ConvertTo-Json -Depth 5) + "`n", [Text.UTF8Encoding]::new($false))

Write-Host "Signature: $payload.sig"
Write-Host "Manifest:  $manifestPath (publish as $source, after $($payloadUrl.AbsoluteUri))"
