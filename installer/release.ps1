<#
.SYNOPSIS
Builds, signs and publishes a Generals Online launcher release (Windows). release.sh is the Linux twin.

.DESCRIPTION
1. Preflight: a clean git tree, the tools, the R2 credentials, and a version newer than the public
   release manifest (launcher_updates.source_url) whose exe is not in the bucket yet.
2. cargo fmt --check, clippy and the tests (unless -SkipTests). The tests run on the shipped
   i686-win7-windows-msvc target with the pinned nightly.
3. installer/package.ps1 -Authenticode: release build, then the Certum one-time code is asked and
   ssign signs GenOnlineLauncher-<version>.exe. The updater (minisign) signature of those final bytes
   and installer-release.json (windows-i686, format "exe") come last.
4. Uploads the exe (immutable, launcher/GenOnlineLauncher-<version>.exe), the same exe under the stable
   download name (no-cache, genonline_setup.exe at the bucket root), genonline_setup.json (version and SHA-256 for the website) and then the manifest (no-cache) to
   Cloudflare R2, and checks that the public manifest and both public exes match what was built.

Nothing is uploaded with -NoUpload. See installer/README.md, "Release".

.PARAMETER CertumEmail
SimplySign account e-mail. Default: $env:CERTUM_EMAIL.

.PARAMETER PublisherCertificateSha256
SHA-256 of the Certum code signing certificate. Default: $env:GENONLINE_PUBLISHER_CERT_SHA256, else the
"Open Source Developer Tin Tin Hamans" certificate, which expires 2027-09-27.

.PARAMETER PrivateKey
Updater (minisign) private key; see package.ps1.

.PARAMETER Ssign
Path of ssign. Default: ssign on PATH.

.PARAMETER Notes
Release notes for the manifest.

.PARAMETER NoUpload
Build and sign, but upload nothing.

.PARAMETER SkipTests
Skip cargo fmt, clippy and the tests.

.PARAMETER AllowDirty
Release from a working tree with uncommitted changes.

.PARAMETER AccountId
Cloudflare account id of the R2 bucket.

.PARAMETER Bucket
R2 bucket that serves https://cdn.generals.online/.

.PARAMETER BucketPrefix
Key prefix of the launcher folder in the bucket (the folder of launcher_updates.source_url).

.PARAMETER AwsProfile
AWS CLI profile with the R2 access key.

.PARAMETER Jobs
Parallel cargo jobs. Default 4.

.PARAMETER Toolchain
Pinned nightly for the Windows 7 target (installer/README.md, "Windows 7"). Default nightly-2026-11-07.
#>
#Requires -Version 7
[CmdletBinding()]
param(
    [string]$CertumEmail,
    [string]$PublisherCertificateSha256 = $(if ($env:GENONLINE_PUBLISHER_CERT_SHA256) { $env:GENONLINE_PUBLISHER_CERT_SHA256 }
        else { '09698BEEF6225FD320F279A02CD910BCC927B941EAC99EB684142ED90A54D0BF' }),
    [string]$PrivateKey,
    [string]$Ssign,
    [string]$Notes,
    [switch]$NoUpload,
    [switch]$SkipTests,
    [switch]$AllowDirty,
    [string]$AccountId = '8cdf866b18a5deeeccd502216daf464d',
    [string]$Bucket = 'online-generals-cdn',
    [string]$BucketPrefix = 'launcher',
    [string]$AwsProfile = 'generals-online-r2',
    [int]$Jobs = 4,
    [string]$Toolchain = 'nightly-2026-11-07'
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$project = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$outputDir = Join-Path $project 'artifacts/installer'

function Invoke-Native([string]$What, [scriptblock]$Command) {
    & $Command
    if ($LASTEXITCODE -ne 0) { throw "$What failed ($LASTEXITCODE)." }
}

if ($AccountId -notmatch '^[0-9a-fA-F]{32}$' -or $Bucket -notmatch '^[a-z0-9][a-z0-9.-]{1,61}[a-z0-9]$' -or $BucketPrefix -notmatch '^[A-Za-z0-9._-]+(/[A-Za-z0-9._-]+)*$') {
    throw 'Invalid R2 account, bucket or prefix.'
}
foreach ($tool in @('git', 'rustup', 'cargo', 'cargo-packager') + @(if (-not $NoUpload) { 'aws' })) {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) { throw "$tool is required (installer/README.md, 'Release')." }
}
$installed = rustup component list --toolchain $Toolchain --installed 2>$null
if ($LASTEXITCODE -ne 0 -or -not ($installed -match '^rust-src')) {
    throw "The $Toolchain toolchain with rust-src is required: rustup toolchain install $Toolchain --profile minimal --component rust-src"
}
if (-not $AllowDirty) {
    $dirty = git -C $project status --porcelain -- .
    if ($LASTEXITCODE -ne 0) { throw 'git status failed.' }
    if ($dirty) { throw "The working tree has uncommitted changes (pass -AllowDirty to release anyway):`n$($dirty -join "`n")" }
}

$cargoToml = Get-Content -LiteralPath (Join-Path $project 'Cargo.toml') -Raw
if ($cargoToml -notmatch '(?m)^version = "(\d+\.\d+\.\d+)"') { throw 'Cargo.toml has no package version.' }
$version = $Matches[1]
$payloadName = "GenOnlineLauncher-$version.exe"
$settings = Get-Content -LiteralPath (Join-Path $project 'config/updater.settings.json') -Raw | ConvertFrom-Json
$manifestUrl = [uri]$settings.launcher_updates.source_url
$manifestName = Split-Path -Leaf $manifestUrl.AbsolutePath
$baseUrl = [uri]::new($manifestUrl, '.')
# The stable download sits at the origin root (https://cdn.generals.online/genonline_setup.exe), outside the prefix.
$stableName = 'genonline_setup.exe'
$stableUrl = [uri]::new($baseUrl, "/$stableName").AbsoluteUri
# The website reads the installer version and SHA-256 from this small public file.
$infoName = 'genonline_setup.json'
$infoUrl = [uri]::new($baseUrl, $infoName).AbsoluteUri
Write-Host "Releasing launcher $version to $baseUrl"

# The published manifest must be older: installed launchers only take a newer version.
$published = Invoke-RestMethod -Uri $manifestUrl -Headers @{ 'Cache-Control' = 'no-cache' } -SkipHttpErrorCheck -StatusCodeVariable status
if ($status -eq 200) {
    if ($published -is [string] -or -not $published.PSObject.Properties['version'] -or "$($published.version)" -notmatch '^\d+\.\d+\.\d+$') {
        throw "The public manifest $manifestUrl has no readable version; refusing to publish over it."
    }
    if ([version]"$($published.version)" -ge [version]$version) {
        throw "The public manifest already offers $($published.version); bump [package] version in Cargo.toml above it."
    }
    Write-Host "Public manifest: $($published.version)"
}
elseif ($status -eq 404) {
    Write-Host 'Public manifest: none; this is the first release there.'
}
else { throw "Cannot read the public manifest $manifestUrl (HTTP $status)." }

$endpoint = "https://$AccountId.r2.cloudflarestorage.com"
$awsCommon = @('--endpoint-url', $endpoint, '--profile', $AwsProfile, '--region', 'auto')
if (-not $NoUpload) {
    # Released launcher files are immutable: refuse to overwrite one.
    $head = aws s3api head-object --bucket $Bucket --key "$BucketPrefix/$payloadName" @awsCommon 2>&1
    if ($LASTEXITCODE -eq 0) { throw "$BucketPrefix/$payloadName already exists in $Bucket; bump the version." }
    if (-not ($head -match '\(404\)|Not Found')) { throw "Cannot check the bucket (aws profile '$AwsProfile'):`n$($head -join "`n")" }
}

if (-not $SkipTests) {
    Push-Location $project
    try {
        Invoke-Native 'cargo fmt --check' { cargo fmt --check }
        Invoke-Native 'cargo clippy' { cargo clippy -j $Jobs --all-targets --test slow -- -D warnings }
        Invoke-Native "cargo +$Toolchain test (Windows 7 target)" {
            cargo "+$Toolchain" test -j 2 -Z build-std --target i686-win7-windows-msvc
        }
        # A release also runs the slow integration tests, which `cargo test` leaves out.
        Invoke-Native "cargo +$Toolchain test --test slow (Windows 7 target)" {
            cargo "+$Toolchain" test -j 2 -Z build-std --target i686-win7-windows-msvc --test slow
        }
    }
    finally { Pop-Location }
}

$package = @{ Authenticode = $true; Jobs = $Jobs; Toolchain = $Toolchain }
foreach ($name in 'CertumEmail', 'PublisherCertificateSha256', 'PrivateKey', 'Ssign', 'Notes') {
    $value = Get-Variable -Name $name -ValueOnly
    if ($value) { $package[$name] = $value }
}
& (Join-Path $PSScriptRoot 'package.ps1') @package

$payload = Join-Path $outputDir $payloadName
$manifestPath = Join-Path $outputDir 'installer-release.json'
foreach ($file in $payload, "$payload.sig", $manifestPath) {
    if (-not (Test-Path -LiteralPath $file -PathType Leaf)) { throw "package.ps1 did not produce $file." }
}
# What the launcher accepts (src/updater/selfupdate.rs): windows-i686, format "exe", the signed exe on the
# manifest's origin, without a query.
$manifest = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json
$expectedUrl = [uri]::new($baseUrl, $payloadName).AbsoluteUri
$signature = (Get-Content -LiteralPath "$payload.sig" -Raw).Trim()
$entry = $manifest.platforms.'windows-i686'
if ($manifest.version -ne $version -or $null -eq $entry -or $entry.url -cne $expectedUrl -or
    $entry.format -cne 'exe' -or $entry.signature -cne $signature) {
    throw "installer-release.json does not describe the signed $expectedUrl $version (format exe)."
}
$sha256 = (Get-FileHash -LiteralPath $payload -Algorithm SHA256).Hash
$infoPath = Join-Path $outputDir $infoName
$info = [ordered]@{ version = $version; sha256 = $sha256; size = (Get-Item -LiteralPath $payload).Length; published = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ') }
[IO.File]::WriteAllText($infoPath, ($info | ConvertTo-Json -Compress), [Text.UTF8Encoding]::new($false))

if ($NoUpload) {
    Write-Host ''
    Write-Host "Built and signed $payloadName and installer-release.json; nothing uploaded (-NoUpload)."
    return
}

foreach ($item in @(
        @{ Path = $payload; Key = "$BucketPrefix/$payloadName"; Cache = 'public, max-age=31536000, immutable'; Type = 'application/vnd.microsoft.portable-executable' },
        @{ Path = $payload; Key = $stableName; Cache = 'no-cache'; Type = 'application/vnd.microsoft.portable-executable' },
        @{ Path = $infoPath; Key = "$BucketPrefix/$infoName"; Cache = 'no-cache'; Type = 'application/json' },
        @{ Path = $manifestPath; Key = "$BucketPrefix/$manifestName"; Cache = 'no-cache, no-store, must-revalidate, no-transform'; Type = 'application/json' }
    )) {
    Invoke-Native "Upload of $($item.Key)" {
        aws s3 cp $item.Path "s3://$Bucket/$($item.Key)" @awsCommon --cache-control $item.Cache --content-type $item.Type --only-show-errors
    }
    Write-Host "Uploaded $($item.Key)"
}

$live = Invoke-RestMethod -Uri $manifestUrl -Headers @{ 'Cache-Control' = 'no-cache' }
$liveEntry = $live.platforms.'windows-i686'
if ($live.version -ne $manifest.version -or $null -eq $liveEntry -or $liveEntry.url -cne $entry.url -or
    $liveEntry.signature -cne $entry.signature -or $liveEntry.format -cne $entry.format) {
    throw "The public manifest $manifestUrl differs from the uploaded one (a cache in front of R2?)."
}
$liveInfo = Invoke-RestMethod -Uri $infoUrl -Headers @{ 'Cache-Control' = 'no-cache' }
if ($liveInfo.version -cne $info.version -or $liveInfo.sha256 -cne $sha256 -or $liveInfo.size -ne $info.size) {
    throw "The public $infoUrl differs from the uploaded one (a cache in front of R2?)."
}
foreach ($publicUrl in $expectedUrl, $stableUrl) {
    $download = Join-Path $outputDir 'public-download.exe'
    try {
        Invoke-WebRequest -Uri $publicUrl -OutFile $download -Headers @{ 'Cache-Control' = 'no-cache' }
        $publicHash = (Get-FileHash -LiteralPath $download -Algorithm SHA256).Hash
    }
    finally { Remove-Item -LiteralPath $download -ErrorAction SilentlyContinue }
    if ($publicHash -ne $sha256) { throw "The public $publicUrl does not match the built exe (SHA-256 $publicHash, expected $sha256)." }
}

Write-Host ''
Write-Host "Published launcher $version"
Write-Host "  $expectedUrl"
Write-Host "  $stableUrl"
Write-Host "  SHA-256 $sha256"
Write-Host "Tag the release commit: git tag -s v$version -m 'Generals Online launcher $version'"
