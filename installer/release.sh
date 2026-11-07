#!/usr/bin/env bash
# Builds, signs and publishes a Generals Online launcher release from Linux (release.ps1 is the
# Windows twin; installer/README.md, "Release").
#
# 1. Preflight: a clean git tree, the tools, the R2 credentials, and a version newer than the public
#    release manifest (launcher_updates.source_url) whose Setup is not in the bucket yet.
# 2. cargo fmt --check and clippy for the Windows target (unless --skip-checks). The tests need
#    Windows; run them there.
# 3. Cross-builds GenOnlineLauncher.exe (cargo-xwin, i686-win7-windows-msvc with the pinned nightly:
#    one build for Windows 7 to 11, installer/README.md "Windows 7"), asks for the Certum
#    one-time code once, and ssign signs the launcher, the uninstaller (inside makensis) and Setup.
#    The updater (minisign) signature and installer-release.json come last.
# 4. Uploads Setup (immutable) and then the manifest (no-cache) to Cloudflare R2, and checks that the
#    public manifest and Setup match what was built. Nothing is uploaded with --no-upload.
set -euo pipefail

usage() {
    cat <<'EOF'
Usage: installer/release.sh [options]

  --certum-email <e-mail>        SimplySign account (default: $CERTUM_EMAIL)
  --publisher-cert-sha256 <hex>  SHA-256 of the Certum code signing certificate
                                 (default: $GO_PUBLISHER_CERT_SHA256)
  --private-key <path>           updater (minisign) private key (default: $CARGO_PACKAGER_SIGN_PRIVATE_KEY,
                                 else ~/.generalsonline-signing/updater.key; password from
                                 $CARGO_PACKAGER_SIGN_PRIVATE_KEY_PASSWORD)
  --ssign <path>                 ssign executable (default: ssign on PATH)
  --ca-file <path>               CA bundle for osslsigncode (default: /etc/ssl/certs/ca-certificates.crt)
  --notes <text>                 release notes for the manifest
  --no-upload                    build and sign, upload nothing
  --skip-checks                  skip cargo fmt and clippy
  --allow-dirty                  release from a working tree with uncommitted changes
  --account-id <id>              Cloudflare account id of the R2 bucket
  --bucket <name>                R2 bucket (default: online-generals-cdn)
  --bucket-prefix <prefix>       launcher folder in the bucket (default: launcher)
  --aws-profile <name>           AWS CLI profile with the R2 key (default: generals-online-r2)
  --jobs <n>                     parallel cargo jobs (default: 4)
  --toolchain <name>             pinned nightly for the Windows 7 target (default: nightly-2026-11-07)
EOF
}

TARGET=i686-win7-windows-msvc
# Static imports of these DLLs stop Windows 7 from loading the launcher: Windows 8+ DLLs (the wrong
# target), and the ones build.rs delay-loads for src/win7_compat.rs.
WIN7_MISSING_DLLS='api-ms-win-core-synch-l1-2-0.dll bcryptprimitives.dll combase.dll api-ms-win-core-winrt-error-l1-1-0.dll user32.dll'
SITE_NAME='Generals Online'
SITE_URL='https://www.playgenerals.online'

die() { printf 'release.sh: %s\n' "$*" >&2; exit 1; }
info() { printf '%s\n' "$*"; }

# ---- PE and signature helpers ------------------------------------------------------------------

# Little-endian unsigned integer of <count> bytes at <offset>.
read_le() {
    local file=$1 offset=$2 count=$3 hex value=0 i
    hex=$(od -An -tx1 -j "$offset" -N "$count" -- "$file" | tr -d ' \n')
    [[ ${#hex} -eq $((count * 2)) ]] || die "$file is too short for a PE header."
    for ((i = count - 1; i >= 0; i--)); do value=$((value * 256 + 16#${hex:i*2:2})); done
    printf '%d' "$value"
}

pe_machine() {
    local file=$1 offset
    [[ $(read_le "$file" 0 2) -eq $((0x5a4d)) ]] || die "$file is not a PE executable."
    offset=$(read_le "$file" $((0x3c)) 4)
    [[ $(read_le "$file" "$offset" 4) -eq $((0x4550)) ]] || die "Invalid PE signature in $file."
    read_le "$file" $((offset + 4)) 2
}

# Names of the DLLs in the PE import directory (static imports only, not delay-loaded ones), lower case.
pe_static_import_dlls() {
    local file=$1 pe optional directories sections count rva descriptor name_rva i header va size raw offset
    pe=$(read_le "$file" $((0x3c)) 4)
    count=$(read_le "$file" $((pe + 6)) 2)
    optional=$((pe + 24))
    if [[ $(read_le "$file" "$optional" 2) -eq $((0x20b)) ]]; then directories=$((optional + 112)); else directories=$((optional + 96)); fi
    sections=$((optional + $(read_le "$file" $((pe + 20)) 2)))
    to_offset() {
        for ((i = 0; i < count; i++)); do
            header=$((sections + 40 * i))
            va=$(read_le "$file" $((header + 12)) 4)
            size=$(read_le "$file" $((header + 8)) 4)
            raw=$(read_le "$file" $((header + 16)) 4)
            ((raw > size)) && size=$raw
            if (($1 >= va && $1 < va + size)); then
                printf '%d' $(($1 - va + $(read_le "$file" $((header + 20)) 4)))
                return
            fi
        done
        die "RVA $1 is outside the sections of $file."
    }
    rva=$(read_le "$file" $((directories + 8)) 4)
    descriptor=$(to_offset "$rva")
    while :; do
        name_rva=$(read_le "$file" $((descriptor + 12)) 4)
        ((name_rva == 0)) && break
        offset=$(to_offset "$name_rva")
        dd if="$file" bs=1 skip="$offset" count=64 2>/dev/null | tr '\0' '\n' | head -n 1 | tr 'A-Z' 'a-z'
        descriptor=$((descriptor + 20))
    done
}

# Whether <file> contains <text> as UTF-16LE (the version resource strings).
contains_utf16() {
    local file=$1 text=$2 pattern='' i char
    for ((i = 0; i < ${#text}; i++)); do
        char=${text:i:1}
        [[ $char == [A-Za-z0-9] ]] || char="\\$char"
        pattern+="$char\\x00"
    done
    LC_ALL=C grep -q -a -P -- "$pattern" "$file"
}

# Minisign texts (updater.key.pub, *.sig) are base64 of "untrusted comment" + a base64 payload;
# bytes 2..9 of the payload are the key id.
minisign_key_id() {
    printf '%s' "$1" | base64 -d | sed -n 2p | base64 -d | od -An -tx1 -j 2 -N 8 | tr -d ' \n' | tr 'a-f' 'A-F'
}

# Signs <file> with the updater key and prints the signature. The key must match the public key
# compiled into the launcher, or no installed launcher would accept the update.
updater_signature() {
    local file=$1 signature public
    rm -f -- "$file.sig"
    cargo packager signer sign --private-key "$PRIVATE_KEY" "$file" >&2 || die "cargo packager signer sign failed."
    [[ -f $file.sig ]] || die "The signer did not write $file.sig."
    signature=$(tr -d '\r\n' <"$file.sig")
    public=$(tr -d '\r\n' <"$PROJECT/installer/updater.key.pub")
    local public_id
    public_id=$(minisign_key_id "$public")
    [[ ${#public_id} -eq 16 ]] || die 'Cannot read the key id of installer/updater.key.pub.'
    [[ $public_id == "$(minisign_key_id "$signature")" ]] ||
        die "The updater private key $PRIVATE_KEY does not match installer/updater.key.pub (key id $(minisign_key_id "$public"))."
    printf '%s' "$signature"
}

# Authenticode: a valid, timestamped signature that carries the pinned certificate.
assert_authenticode() {
    local file=$1 scratch report fingerprints
    scratch=$(mktemp -d)
    report=$(osslsigncode verify -in "$file" -CAfile "$CA_FILE" -TSA-CAfile "$CA_FILE" 2>&1) || {
        rm -rf -- "$scratch"
        die "$file has no valid Authenticode signature:
$report"
    }
    # osslsigncode prints "Timestamp is not available" without one, so require the verified line.
    if ! grep -q 'Timestamp Server Signature verification: ok' <<<"$report" || grep -q 'Timestamp is not available' <<<"$report"; then
        rm -rf -- "$scratch"
        die "$file carries no verified timestamp: the signature would expire with the certificate."
    fi
    osslsigncode extract-signature -in "$file" -out "$scratch/signature.der" >/dev/null 2>&1 ||
        { rm -rf -- "$scratch"; die "Cannot extract the signature of $file."; }
    openssl pkcs7 -inform DER -in "$scratch/signature.der" -print_certs -out "$scratch/certs.pem" ||
        { rm -rf -- "$scratch"; die "Cannot read the certificates of $file."; }
    # One file per certificate (the subject/issuer lines between them are dropped).
    fingerprints=$(awk -v dir="$scratch" '/-BEGIN CERTIFICATE-/{n++; keep=1} keep{print > (dir "/single-" n ".pem")} /-END CERTIFICATE-/{keep=0}' "$scratch/certs.pem" &&
        for cert in "$scratch"/single-*.pem; do
            openssl x509 -in "$cert" -noout -fingerprint -sha256 | sed 's/.*=//; s/://g'
        done) || { rm -rf -- "$scratch"; die "Cannot read the certificates of $file."; }
    rm -rf -- "$scratch"
    grep -qix -- "$PUBLISHER_CERT_SHA256" <<<"$fingerprints" ||
        die "$file is not signed with the pinned publisher certificate (found: $(tr '\n' ' ' <<<"$fingerprints"))."
    info "Authenticode OK: $(basename -- "$file")"
}

run_ssign() {
    "$SSIGN" -n "$SITE_NAME" -u "$SITE_URL" "$1" || die "ssign $1 failed."
}

http_status() { # <url> <out file>: prints the HTTP status
    curl -sS -L -H 'Cache-Control: no-cache' -o "$2" -w '%{http_code}' -- "$1"
}

# ---- Main --------------------------------------------------------------------------------------
main() {
    PROJECT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
    local certum_email=${CERTUM_EMAIL:-} notes='' no_upload=0 skip_checks=0 allow_dirty=0
    local account_id=8cdf866b18a5deeeccd502216daf464d bucket=online-generals-cdn bucket_prefix=launcher
    local aws_profile=generals-online-r2 jobs=4 toolchain=nightly-2026-11-07
    PUBLISHER_CERT_SHA256=${GO_PUBLISHER_CERT_SHA256:-}
    PRIVATE_KEY=${CARGO_PACKAGER_SIGN_PRIVATE_KEY:-$HOME/.generalsonline-signing/updater.key}
    SSIGN=''
    CA_FILE=/etc/ssl/certs/ca-certificates.crt
    while (($#)); do
        case $1 in
            --certum-email) certum_email=${2:?}; shift ;;
            --publisher-cert-sha256) PUBLISHER_CERT_SHA256=${2:?}; shift ;;
            --private-key) PRIVATE_KEY=${2:?}; shift ;;
            --ssign) SSIGN=${2:?}; shift ;;
            --ca-file) CA_FILE=${2:?}; shift ;;
            --notes) notes=${2:?}; shift ;;
            --no-upload) no_upload=1 ;;
            --skip-checks) skip_checks=1 ;;
            --allow-dirty) allow_dirty=1 ;;
            --account-id) account_id=${2:?}; shift ;;
            --bucket) bucket=${2:?}; shift ;;
            --bucket-prefix) bucket_prefix=${2:?}; shift ;;
            --aws-profile) aws_profile=${2:?}; shift ;;
            --jobs) jobs=${2:?}; shift ;;
            --toolchain) toolchain=${2:?}; shift ;;
            -h | --help) usage; return 0 ;;
            *) usage >&2; die "Unknown option $1" ;;
        esac
        shift
    done

    # ---- 1. Preflight ----------------------------------------------------------------------
    [[ $account_id =~ ^[0-9a-fA-F]{32}$ && $bucket =~ ^[a-z0-9][a-z0-9.-]{1,61}[a-z0-9]$ &&
        $bucket_prefix =~ ^[A-Za-z0-9._-]+(/[A-Za-z0-9._-]+)*$ ]] || die 'Invalid R2 account, bucket or prefix.'
    [[ $jobs =~ ^[0-9]+$ ]] || die '--jobs must be a number.'
    [[ -n $certum_email ]] || die 'Pass --certum-email or set CERTUM_EMAIL (the SimplySign account).'
    [[ $PUBLISHER_CERT_SHA256 =~ ^[0-9A-Fa-f]{64}$ ]] ||
        die 'Pass --publisher-cert-sha256 or set GO_PUBLISHER_CERT_SHA256 (64 hex digits).'
    [[ -f $PRIVATE_KEY ]] || die "Updater private key not found: $PRIVATE_KEY (--private-key)."
    [[ -f $CA_FILE ]] || die "CA bundle not found: $CA_FILE (--ca-file)."
    local tool tools=(git rustup cargo cargo-xwin cargo-packager makensis osslsigncode openssl jq curl sha256sum od 7z)
    ((no_upload)) || tools+=(aws)
    for tool in "${tools[@]}"; do
        command -v "$tool" >/dev/null || die "$tool is required (installer/README.md, 'Release')."
    done
    rustup component list --toolchain "$toolchain" --installed 2>/dev/null | grep '^rust-src' >/dev/null ||
        die "The $toolchain toolchain with rust-src is required: rustup toolchain install $toolchain --profile minimal --component rust-src"
    [[ -n $SSIGN ]] || SSIGN=$(command -v ssign || true)
    [[ -n $SSIGN && -x $SSIGN ]] || die 'ssign was not found: install it (installer/README.md, "Release") or pass --ssign.'
    SSIGN=$(realpath -- "$SSIGN")
    # The command goes into an NSIS !uninstfinalize '...' string that makensis runs through /bin/sh.
    [[ $SSIGN != *[\'\`\"\$\\]* ]] || die "The ssign path must not contain quotes, \$ or backslashes: $SSIGN"
    # The packager's signer reads the key from --private-key; the environment copy must not be a second source.
    unset CARGO_PACKAGER_SIGN_PRIVATE_KEY

    cd -- "$PROJECT" # cargo reads .cargo/config.toml (static CRT) relative to the current directory
    if ((!allow_dirty)); then
        local dirty
        dirty=$(git status --porcelain -- .) || die 'git status failed: release from a git checkout (or pass --allow-dirty).'
        [[ -z $dirty ]] || die "The working tree has uncommitted changes (pass --allow-dirty to release anyway):
$dirty"
    fi

    local version setup_name manifest_url manifest_name base_url
    version=$(tr -d '\r' <Cargo.toml | sed -n 's/^version = "\([0-9]*\.[0-9]*\.[0-9]*\)"$/\1/p' | head -n 1)
    [[ -n $version ]] || die 'Cargo.toml has no package version.'
    setup_name="GeneralsOnlineSetup-$version.exe"
    manifest_url=$(jq -er '.launcher_updates.source_url' config/updater.settings.json)
    manifest_name=${manifest_url##*/}
    base_url=${manifest_url%/*}/
    info "Releasing launcher $version to $base_url"

    local output_dir=$PROJECT/artifacts/installer
    mkdir -p -- "$output_dir"
    local status published
    status=$(http_status "$manifest_url" "$output_dir/public-manifest.json") || die "Cannot read $manifest_url."
    if [[ $status == 200 ]]; then
        published=$(jq -r 'if type == "object" then .version // "" else "" end' "$output_dir/public-manifest.json" 2>/dev/null || true)
        [[ $published =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] ||
            die "The public manifest $manifest_url has no readable version; refusing to publish over it."
    elif [[ $status == 404 ]]; then
        published=''
    else
        die "Cannot read the public manifest $manifest_url (HTTP $status)."
    fi
    rm -f -- "$output_dir/public-manifest.json"
    if [[ $published =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
        [[ $(printf '%s\n%s\n' "$published" "$version" | sort -V | tail -n 1) == "$version" && $published != "$version" ]] ||
            die "The public manifest already offers $published; bump [package] version in Cargo.toml above it."
        info "Public manifest: $published"
    else
        info 'Public manifest: none; this is the first release there.'
    fi

    local aws_common=(--endpoint-url "https://$account_id.r2.cloudflarestorage.com" --profile "$aws_profile" --region auto)
    if ((!no_upload)); then
        # Released Setup files are immutable: refuse to overwrite one.
        local head
        if head=$(aws s3api head-object --bucket "$bucket" --key "$bucket_prefix/$setup_name" "${aws_common[@]}" 2>&1); then
            die "$bucket_prefix/$setup_name already exists in $bucket; bump the version."
        fi
        grep -qE '\(404\)|Not Found' <<<"$head" || die "Cannot check the bucket (aws profile '$aws_profile'):
$head"
    fi

    # A wrong updater key fails here, before the build and before any Certum signature is spent.
    local probe=$output_dir/updater-key-probe.txt
    printf 'Generals Online updater key probe' >"$probe"
    updater_signature "$probe" >/dev/null
    rm -f -- "$probe" "$probe.sig"

    # ---- 2. Checks -------------------------------------------------------------------------
    if ((!skip_checks)); then
        cargo fmt --check || die 'cargo fmt --check failed.'
        # Lints are target-independent here; the stable Windows target needs no build-std.
        cargo xwin clippy --target x86_64-pc-windows-msvc -j "$jobs" --all-targets -- -D warnings || die 'cargo clippy failed.'
        info 'Tests: not run on Linux (the launcher tests need Windows); run cargo test there.'
    fi

    # ---- 3. Build ----------------------------------------------------------------------------
    cargo "+$toolchain" xwin build --release --target "$TARGET" -j "$jobs" -Z build-std=std,panic_abort ||
        die 'cargo xwin build failed.'
    local exe=$PROJECT/target/$TARGET/release/GenOnlineLauncher.exe
    [[ -f $exe ]] || die "Missing $exe."
    [[ $(pe_machine "$exe") -eq $((0x14c)) ]] || die 'GenOnlineLauncher.exe must be a 32-bit x86 executable.'
    contains_utf16 "$exe" "$version.0" ||
        die "GenOnlineLauncher.exe has no version resource $version.0 (build.rs did not embed the Windows resources; is llvm-rc installed?)."
    if LC_ALL=C grep -q -a -i -E '(vcruntime140(_1)?|msvcp140)\.dll' "$exe"; then
        die 'GenOnlineLauncher.exe imports a CRT DLL: the static CRT (.cargo/config.toml) is not in effect.'
    fi
    local dll imports blocking=''
    # A plain substitution, so a malformed PE stops the release instead of reading as no imports.
    imports=$(pe_static_import_dlls "$exe") || die "Cannot read the imports of $exe."
    [[ -n $imports ]] || die "$exe has no static imports, which no real build has."
    while read -r dll; do
        [[ " $WIN7_MISSING_DLLS " == *" $dll "* ]] && blocking+="$dll "
    done <<<"$imports"
    [[ -z $blocking ]] ||
        die "GenOnlineLauncher.exe statically imports ${blocking% }, so Windows 7 cannot load it (build for $TARGET with build.rs's delay-loading)."
    info "GenOnlineLauncher.exe $version (x86, version resource, no CRT DLL imports, loadable on Windows 7)"

    local produced=$output_dir/GenOnlineLauncher_${version}_x86-setup.exe
    local setup=$output_dir/$setup_name
    local manifest_path=$output_dir/installer-release.json
    rm -f -- "$produced" "$setup" "$setup.sig" "$manifest_path"
    # cargo-packager takes the launcher from <target dir>/<target>/release and ignores
    # --binaries-dir, so the signed copy is staged as its own target dir (CARGO_TARGET_DIR).
    local stage=$output_dir/stage nsis_conf=$output_dir/nsisconf
    local staged_exe=$stage/$TARGET/release/GenOnlineLauncher.exe
    rm -rf -- "$stage"
    mkdir -p -- "${staged_exe%/*}" "$nsis_conf"
    cp -- "$exe" "$staged_exe"

    # ---- 3b. Authenticode: launcher, uninstaller (inside makensis), Setup ------------------
    local code
    read -r -p 'Certum SimplySign one-time code (6 digits): ' code || die 'No one-time code was entered.'
    code=${code//[[:space:]]/}
    [[ $code =~ ^[0-9]{6}$ ]] || die 'The one-time code must be 6 digits.'
    export CERTUM_EMAIL=$certum_email CERTUM_TOKEN=$code
    # The first ssign call logs in with the code at once (it expires in about 30 s); later calls,
    # including the one makensis runs for the uninstaller, reuse ssign's cached session.
    run_ssign "$staged_exe"
    assert_authenticode "$staged_exe"
    printf "!define GO_UNINSTALLER_SIGN_COMMAND '\"%s\" -n \"%s\" -u \"%s\" \"%%1\"'\n" \
        "$SSIGN" "$SITE_NAME" "$SITE_URL" >"$nsis_conf/nsisconf.nsh"
    NSISCONFDIR=$nsis_conf CARGO_TARGET_DIR=$stage cargo packager --release --formats nsis --target "$TARGET" ||
        die 'cargo packager failed.'
    [[ -f $produced ]] || die "cargo-packager did not produce $produced."
    mv -- "$produced" "$setup"
    # Setup must carry exactly the signed launcher: extract it and compare.
    local check=$output_dir/setup-check
    rm -rf -- "$check"
    7z x -y "-o$check" "$setup" GenOnlineLauncher.exe >/dev/null || die "7-Zip could not read $setup."
    cmp -s -- "$check/GenOnlineLauncher.exe" "$staged_exe" ||
        { rm -rf -- "$check"; die "Setup does not contain $staged_exe (cargo-packager packaged another launcher)."; }
    rm -rf -- "$check"
    info "Setup carries $staged_exe"
    run_ssign "$setup"
    assert_authenticode "$setup"
    unset CERTUM_TOKEN

    # ---- 3c. Updater signature and manifest (the updater signature covers the final bytes) --
    local signature sha256
    signature=$(updater_signature "$setup")
    sha256=$(sha256sum -- "$setup" | cut -d ' ' -f 1 | tr 'a-f' 'A-F')
    jq -n --arg version "$version" --arg notes "${notes:-Generals Online launcher $version}" \
        --arg date "$(date -u +%Y-%m-%dT%H:%M:%SZ)" --arg url "$base_url$setup_name" --arg signature "$signature" \
        '{version: $version, notes: $notes, pub_date: $date,
          platforms: {"windows-i686": {url: $url, signature: $signature, format: "nsis"},
                      "windows-x86_64": {url: $url, signature: $signature, format: "nsis"}}}' >"$manifest_path"
    info ''
    info "Setup:     $setup ($(stat -c %s -- "$setup") bytes)"
    info "SHA-256:   $sha256"
    info "Key id:    $(minisign_key_id "$signature")"
    info "Manifest:  $manifest_path"

    if ((no_upload)); then
        info "Built and signed $setup_name; nothing uploaded (--no-upload)."
        return 0
    fi

    # ---- 4. Upload: Setup first, the manifest last -----------------------------------------
    aws s3 cp "$setup" "s3://$bucket/$bucket_prefix/$setup_name" "${aws_common[@]}" \
        --cache-control 'public, max-age=31536000, immutable' \
        --content-type application/vnd.microsoft.portable-executable --only-show-errors ||
        die "Upload of $setup_name failed."
    info "Uploaded $bucket_prefix/$setup_name"
    aws s3 cp "$manifest_path" "s3://$bucket/$bucket_prefix/$manifest_name" "${aws_common[@]}" \
        --cache-control 'no-cache, no-store, must-revalidate, no-transform' \
        --content-type application/json --only-show-errors ||
        die "Upload of $manifest_name failed."
    info "Uploaded $bucket_prefix/$manifest_name"

    # ---- 5. What players get ---------------------------------------------------------------
    local live=$output_dir/public-manifest.json download=$output_dir/public-$setup_name
    [[ $(http_status "$manifest_url" "$live") == 200 ]] || die "The public manifest $manifest_url cannot be read back."
    local field
    # windows-i686 for the 32-bit launcher, windows-x86_64 for launchers installed while it was 64-bit.
    for field in .version '.platforms."windows-i686".url' '.platforms."windows-i686".signature' \
        '.platforms."windows-x86_64".url' '.platforms."windows-x86_64".signature'; do
        [[ $(jq -r "$field" "$live") == "$(jq -r "$field" "$manifest_path")" ]] ||
            die "The public manifest $manifest_url differs from the uploaded one ($field; a cache in front of R2?)."
    done
    [[ $(http_status "$base_url$setup_name" "$download") == 200 ]] || die "The public $base_url$setup_name cannot be downloaded."
    local public_sha
    public_sha=$(sha256sum -- "$download" | cut -d ' ' -f 1 | tr 'a-f' 'A-F')
    rm -f -- "$live" "$download"
    [[ $public_sha == "$sha256" ]] || die "The public $base_url$setup_name does not match the built Setup (SHA-256 $public_sha)."

    info ''
    info "Published launcher $version"
    info "  $base_url$setup_name"
    info "  SHA-256 $sha256"
    info "Tag the release commit: git tag launcher-v$version"
}

if [[ ${BASH_SOURCE[0]} == "$0" ]]; then
    main "$@"
fi
