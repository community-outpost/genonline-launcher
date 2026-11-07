<#
.SYNOPSIS
Packages the Generals Online launcher: NSIS Setup (cargo-packager), updater signature and release manifest.

.DESCRIPTION
1. Builds the release launcher for i686-win7-windows-msvc (one 32-bit build for Windows 7 to 11, 32- and
   64-bit; a tier-3
   target, so the pinned nightly -Toolchain with -Z build-std), unless -SkipCargoBuild, and checks
   that no static import names a DLL Windows 7 lacks (installer/README.md, "Windows 7").
2. Runs `cargo packager --release` (configuration: [package.metadata.packager] in Cargo.toml and the
   NSIS template installer/nsis/installer.nsi).
3. Renames the Setup to GeneralsOnlineSetup-<version>.exe, signs it for the self-update with the
   updater private key (`cargo packager signer sign`) and writes installer-release.json, the release
   manifest cargo-packager-updater reads (see installer/README.md).
4. Prints sizes and SHA-256 hashes.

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
Package the existing target/i686-win7-windows-msvc/release/GenOnlineLauncher.exe.

.PARAMETER Toolchain
The pinned nightly toolchain for the Windows 7 target. Default nightly-2026-11-07 (rustup toolchain
install nightly-2026-11-07 --profile minimal --component rust-src).

.PARAMETER Authenticode
Authenticode-sign the launcher, the uninstaller and Setup with Certum SimplySign through ssign
(installer/README.md, "Release"). After the build the script asks for the one-time code of the
SimplySign app; ssign keeps the session for about 18 minutes, which covers the three signatures. The
launcher is signed in a staged copy (artifacts/installer/stage), so target/ stays unsigned.
Every signature must verify and carry -PublisherCertificateSha256. Requires the updater signature.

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
    [string]$PublisherCertificateSha256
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
    if (-not $Ssign) { $Ssign = Get-Command ssign -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1 | ForEach-Object Source }
    if (-not $Ssign -or -not (Test-Path -LiteralPath $Ssign -PathType Leaf)) { throw 'ssign was not found: install it (installer/README.md, "Release") or pass -Ssign.' }
    $Ssign = [IO.Path]::GetFullPath($Ssign)
    # The command goes into an NSIS !uninstfinalize '...' string.
    if ($Ssign -match "['``]") { throw "The ssign path must not contain quotes: $Ssign" }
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
if (-not (Get-Command cargo-packager -ErrorAction SilentlyContinue)) {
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
if ((Get-PeMachine $exe) -ne 0x14c) { throw 'GenOnlineLauncher.exe must be a 32-bit x86 executable (the NSIS Setup is built for x86).' }
$raw = (Get-Item -LiteralPath $exe).VersionInfo
$exeVersion = '{0}.{1}.{2}' -f $raw.FileMajorPart, $raw.FileMinorPart, $raw.FileBuildPart
$cargo = Get-Content -LiteralPath (Join-Path $project 'Cargo.toml') -Raw
if ($cargo -notmatch '(?m)^version = "(\d+\.\d+\.\d+)"') { throw 'Cargo.toml has no package version.' }
$version = $Matches[1]
if ($exeVersion -ne $version -or $raw.FilePrivatePart -ne 0) {
    throw "GenOnlineLauncher.exe FileVersion $($raw.FileVersion) does not match the Cargo.toml version $version (rebuild without -SkipCargoBuild)."
}
$crt = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($exe))
if ($crt -match '(?i)(vcruntime140(_1)?|msvcp140)\.dll') {
    throw "GenOnlineLauncher.exe imports $($Matches[0]): the static CRT (.cargo/config.toml) is not in effect."
}
$blocking = @(Get-PeStaticImportDlls $exe | Where-Object { $win7MissingDlls -contains $_.ToLowerInvariant() })
if ($blocking) {
    throw "GenOnlineLauncher.exe statically imports $($blocking -join ', '), so Windows 7 cannot load it (build for $target with build.rs's delay-loading)."
}
Write-Host "GenOnlineLauncher.exe $version (x86, no CRT DLL imports, loadable on Windows 7)"

$produced = Join-Path $outputDir "GenOnlineLauncher_${version}_x86-setup.exe"
$setup = Join-Path $outputDir "GeneralsOnlineSetup-$version.exe"
foreach ($stale in @($produced, $setup, "$setup.sig", (Join-Path $outputDir 'installer-release.json'))) {
    if (Test-Path -LiteralPath $stale) { Remove-Item -LiteralPath $stale }
}
# cargo-packager takes the launcher from <target dir>/<target>/release and ignores --binaries-dir, so
# the signed copy is staged as its own target dir (CARGO_TARGET_DIR) below.
$packagerArgs = @('packager', '--release', '--formats', 'nsis', '--target', $target)
$packagedExe = $exe
$sevenZip = @(Get-Command 7z -CommandType Application -ErrorAction SilentlyContinue | ForEach-Object Source) +
    @(Join-Path $env:ProgramFiles '7-Zip' '7z.exe') | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
if (-not $sevenZip) { throw '7-Zip (7z.exe) is required to check the launcher inside Setup: install it or put 7z on PATH.' }

# ---- 1b. Authenticode: the launcher, and the uninstaller through NSIS --------------------------
$savedNsisConf = $env:NSISCONFDIR
$savedTargetDir = $env:CARGO_TARGET_DIR
try {
    if ($Authenticode) {
        $stage = Assert-Inside (Join-Path $outputDir 'stage') $project
        if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
        [IO.Directory]::CreateDirectory($stage) | Out-Null
        $stagedRelease = Join-Path $stage "$target/release"
        [IO.Directory]::CreateDirectory($stagedRelease) | Out-Null
        $stagedExe = Join-Path $stagedRelease 'GenOnlineLauncher.exe'
        Copy-Item -LiteralPath $exe -Destination $stagedExe
        $code = Read-Host 'Certum SimplySign one-time code (6 digits)'
        if ($code -notmatch '^\s*\d{6}\s*$') { throw 'The one-time code must be 6 digits.' }
        $env:CERTUM_EMAIL = $CertumEmail
        $env:CERTUM_TOKEN = $code.Trim()
        # The first ssign call logs in with the code at once (it expires in about 30 s); later calls,
        # including the one makensis runs for the uninstaller, reuse ssign's cached session.
        Invoke-Ssign $stagedExe
        Assert-Authenticode $stagedExe
        $nsisConf = Assert-Inside (Join-Path $outputDir 'nsisconf') $project
        [IO.Directory]::CreateDirectory($nsisConf) | Out-Null
        [IO.File]::WriteAllText((Join-Path $nsisConf 'nsisconf.nsh'),
            "!define GO_UNINSTALLER_SIGN_COMMAND '`"$Ssign`" -n `"Generals Online`" -u `"https://www.playgenerals.online`" `"%1`"'`r`n",
            [Text.UTF8Encoding]::new($false))
        $env:NSISCONFDIR = $nsisConf
        $env:CARGO_TARGET_DIR = $stage
        $packagedExe = $stagedExe
    }

    # ---- 2. cargo-packager (NSIS) ----------------------------------------------------------------
    Push-Location $project
    try { Invoke-Native 'cargo packager' { cargo @packagerArgs } }
    finally { Pop-Location }
    if (-not (Test-Path -LiteralPath $produced -PathType Leaf)) { throw "cargo-packager did not produce $produced." }
    Move-Item -LiteralPath $produced -Destination $setup
    # Setup must carry exactly the launcher that was built (and signed): extract it and compare.
    $check = Assert-Inside (Join-Path $outputDir 'setup-check') $project
    if (Test-Path -LiteralPath $check) { Remove-Item -LiteralPath $check -Recurse -Force }
    try {
        & $sevenZip x -y "-o$check" $setup 'GenOnlineLauncher.exe' | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "7-Zip could not read $setup ($LASTEXITCODE)." }
        $inside = Join-Path $check 'GenOnlineLauncher.exe'
        if (-not (Test-Path -LiteralPath $inside -PathType Leaf) -or
            (Get-FileHash -LiteralPath $inside).Hash -ne (Get-FileHash -LiteralPath $packagedExe).Hash) {
            throw "Setup does not contain $packagedExe (cargo-packager packaged another launcher)."
        }
    }
    finally { Remove-Item -LiteralPath $check -Recurse -Force -ErrorAction SilentlyContinue }
    Write-Host "Setup carries $packagedExe"
    if ($Authenticode) {
        Invoke-Ssign $setup
        Assert-Authenticode $setup
    }
}
finally {
    # The one-time code and the NSIS configuration must not outlive this script in the session.
    Remove-Item Env:CERTUM_TOKEN -ErrorAction SilentlyContinue
    $env:NSISCONFDIR = $savedNsisConf
    $env:CARGO_TARGET_DIR = $savedTargetDir
}

# ---- 3. Updater signature and release manifest ----------------------------------------------
# The updater signature covers the final bytes, so it comes after every Authenticode signature.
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

$signature = New-UpdaterSignature $setup
Write-Host "Key id:      $(Get-MinisignKeyId $signature)"

$settings = Get-Content -LiteralPath (Join-Path $project 'config/updater.settings.json') -Raw | ConvertFrom-Json
$source = [uri]$settings.launcher_updates.source_url
if (-not $ReleaseBaseUrl) { $ReleaseBaseUrl = [uri]::new($source, '.').AbsoluteUri }
if (-not $ReleaseBaseUrl.EndsWith('/')) { $ReleaseBaseUrl += '/' }
$setupUrl = [uri]::new([uri]$ReleaseBaseUrl, [uri]::EscapeDataString($file.Name))
if ($setupUrl.GetLeftPart([UriPartial]::Authority) -ne $source.GetLeftPart([UriPartial]::Authority)) {
    Write-Warning "The Setup URL $setupUrl does not share the origin of $source; the launcher would refuse this manifest."
}
if (-not $Notes) { $Notes = "Generals Online launcher $version" }
$platform = [ordered]@{
    url       = $setupUrl.AbsoluteUri
    signature = $signature
    format    = 'nsis'
}
# The 32-bit launcher reads windows-i686; launchers installed while it was 64-bit read
# windows-x86_64. Both get the same (32-bit) Setup.
$manifest = [ordered]@{
    version  = $version
    notes    = $Notes
    pub_date = [DateTime]::UtcNow.ToString("yyyy-MM-dd'T'HH:mm:ss'Z'")
    platforms = [ordered]@{
        'windows-i686'   = $platform
        'windows-x86_64' = $platform
    }
}
$manifestPath = Join-Path $outputDir 'installer-release.json'
[IO.File]::WriteAllText($manifestPath, ($manifest | ConvertTo-Json -Depth 5) + "`n", [Text.UTF8Encoding]::new($false))

Write-Host "Signature:   $setup.sig"
Write-Host "Manifest:    $manifestPath (publish as $source)"
