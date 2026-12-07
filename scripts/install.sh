#!/bin/sh
# OpenSUI universal installer. Strict POSIX sh; no bash-only constructs.
set -eu

GITHUB_REPO="nexus-tech-th/opensui"
DEFAULT_RELEASE_BASE_URL="https://github.com/nexus-tech-th/opensui/releases"
CHECKSUM_MANIFEST="SHA256SUMS.txt"
TAR_MAX_ENTRIES=16
TAR_MAX_UNCOMPRESSED_BYTES=268435456

die() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

warn() {
    printf 'warning: %s\n' "$*" >&2
}

have_command() {
    command -v "$1" >/dev/null 2>&1
}

usage() {
    cat <<'USAGE'
OpenSUI (水) universal installer

Usage:
  sh install.sh [OPTIONS]

Options:
  --mode auto|server|desktop|cli  Installation mode (default: auto)
  --version vX.Y.Z                Release version to install (default: latest)
  --prefix DIR                    Directory for the opensui binary
                                  (default: ~/.local/bin, or /usr/local/bin as root/--system)
  --system                        Install into /usr/local/bin; with --service use a
                                  system unit running as the unprivileged opensui account
  --service                       Install and start the system service
  --no-service                    Never install the system service
  --from-source                   Build the release binary with cargo instead of downloading
  --no-modify-path                Do not update shell profile PATH entries
  --yes, -y                       Answer yes to optional installation prompts
  --dry-run                       Print the full installation plan and change nothing
  --detect-only                   Print detected environment key=value pairs and exit
  --help, -h                      Show this help

Environment overrides:
  OPENSUI_INSTALL_MODE       Same as --mode
  OPENSUI_VERSION            Same as --version
  OPENSUI_INSTALL_DIR        Same as --prefix
  OPENSUI_INSTALL_BASE_URL   HTTPS release base URL (loopback HTTP is allowed only
                             when this variable is explicitly set for local tests)
USAGE
}

is_truthy_override() {
    case $1 in
        1|true|TRUE|yes|YES|on|ON) return 0 ;;
        *) return 1 ;;
    esac
}

is_falsy_override() {
    case $1 in
        0|false|FALSE|no|NO|off|OFF) return 0 ;;
        *) return 1 ;;
    esac
}

expand_user_path() {
    case $1 in
        \~)
            [ -n "${HOME:-}" ] || die '--prefix ~ cannot be expanded because HOME is not set'
            printf '%s\n' "$HOME"
            ;;
        \~/*)
            [ -n "${HOME:-}" ] || die '--prefix ~/... cannot be expanded because HOME is not set'
            printf '%s/%s\n' "$HOME" "${1#~/}"
            ;;
        *)
            printf '%s\n' "$1"
            ;;
    esac
}

normalize_prefix() {
    # Keep '/' intact, but remove redundant trailing slashes from non-root paths.
    while [ "$1" != "/" ] && [ "${1%/}" != "$1" ]; do
        set -- "${1%/}"
    done
    printf '%s\n' "$1"
}

validate_version() {
    # The version becomes a URL path component. Accept semver-shaped values only;
    # this rejects traversal, whitespace, percent-encoding tricks, and CRLF input.
    if printf '%s' "$1" | grep -Eq '^v[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.-]+)*$'; then
        return 0
    fi
    die "invalid version '$1' (expected vX.Y.Z, optionally with semver pre-release/build suffixes)"
}

is_loopback_http_url() {
    case $1 in
        http://127.0.0.1|http://127.0.0.1/*|http://127.0.0.1:*) return 0 ;;
        http://localhost|http://localhost/*|http://localhost:*) return 0 ;;
        *) return 1 ;;
    esac
}

validate_release_base_url() {
    case $1 in
        *@*|*' '*|*'	'*)
            die 'release base URL must not contain credentials or whitespace'
            ;;
    esac

    case $1 in
        https://*)
            ;;
        http://*)
            if [ "$EXPLICIT_BASE_URL" != "true" ] || ! is_loopback_http_url "$1"; then
                die 'release downloads require HTTPS; loopback http://127.0.0.1 or http://localhost is allowed only through an explicit OPENSUI_INSTALL_BASE_URL test override'
            fi
            ;;
        *)
            die "release base URL must start with https:// (got '$1')"
            ;;
    esac
}

download_file() {
    DL_URL=$1
    DL_OUT=$2

    if have_command curl; then
        if [ "$ALLOW_LOOPBACK_HTTP" = "true" ] && is_loopback_http_url "$DL_URL"; then
            curl -fsSL --connect-timeout 20 --retry 2 -o "$DL_OUT" "$DL_URL" 2>/dev/null
        else
            curl -fsSL --proto '=https' --tlsv1.2 --connect-timeout 20 --retry 2 -o "$DL_OUT" "$DL_URL" 2>/dev/null
        fi
    elif have_command wget; then
        if [ "$ALLOW_LOOPBACK_HTTP" = "true" ] && is_loopback_http_url "$DL_URL"; then
            wget -q -O "$DL_OUT" "$DL_URL" 2>/dev/null
        else
            wget --https-only -q -O "$DL_OUT" "$DL_URL" 2>/dev/null
        fi
    else
        die 'neither curl nor wget is installed; install one of them or use --from-source'
    fi
}

sha256_file() {
    if have_command sha256sum; then
        sha256sum "$1" | awk '{print $1}'
    elif have_command shasum; then
        shasum -a 256 "$1" | awk '{print $1}'
    elif have_command openssl; then
        openssl dgst -sha256 "$1" | awk '{print $NF}'
    else
        die 'no SHA-256 tool found (need sha256sum, shasum, or openssl)'
    fi
}

manifest_entry_for() {
    awk -v want="$2" '
        $2 == want {
            if (found) exit 2
            found = 1
            print $1
        }
        END { if (!found) exit 1 }
    ' "$1"
}

validate_hex_digest() {
    case $1 in
        *[!0-9a-f]*|'')
            return 1
            ;;
    esac
    [ "${#1}" -eq 64 ]
}

verify_file_sha256() {
    VERIFY_FILE=$1
    VERIFY_NAME=$2
    VERIFY_MANIFEST=$3

    if ! EXPECTED_HEX=$(manifest_entry_for "$VERIFY_MANIFEST" "$VERIFY_NAME"); then
        die "checksum manifest does not contain an exact entry for $VERIFY_NAME; refusing to install"
    fi
    if ! validate_hex_digest "$EXPECTED_HEX"; then
        die "checksum manifest entry for $VERIFY_NAME is not a lowercase 64-character SHA-256 digest; refusing to install"
    fi

    ACTUAL_HEX=$(sha256_file "$VERIFY_FILE")
    if ! validate_hex_digest "$ACTUAL_HEX"; then
        die "could not compute a valid SHA-256 digest for $VERIFY_NAME; refusing to install"
    fi
    if [ "$ACTUAL_HEX" != "$EXPECTED_HEX" ]; then
        die "SHA-256 checksum mismatch for $VERIFY_NAME; refusing to install a tampered or corrupt archive"
    fi
}

validate_tar_member_path() {
    case $1 in
        ''|/*|..|../*|*/..|*/../*|*\\*)
            return 1
            ;;
    esac
    return 0
}

validate_tar_archive() {
    TAR_ARCHIVE=$1
    TAR_LISTING=$TMP_WORK/archive.entries
    TAR_VERBOSE=$TMP_WORK/archive.entries.verbose
    TAR_FOUND_BINARY=0
    TAR_PROBE_BYTES=$((TAR_MAX_UNCOMPRESSED_BYTES + 1))

    TAR_MEASURE_STATUS=$TMP_WORK/archive.measure-status
    rm -f "$TAR_MEASURE_STATUS"
    TAR_UNCOMPRESSED_BYTES=$(
        (tar -xOzf "$TAR_ARCHIVE" 2>/dev/null; printf '%s\n' "$?" >"$TAR_MEASURE_STATUS") |
            head -c "$TAR_PROBE_BYTES" |
            wc -c |
            tr -d '[:space:]'
    )
    case $TAR_UNCOMPRESSED_BYTES in
        ''|*[!0-9]*)
            die 'could not measure the uncompressed release archive size; refusing extraction'
            ;;
    esac
    if [ "$TAR_UNCOMPRESSED_BYTES" -gt "$TAR_MAX_UNCOMPRESSED_BYTES" ]; then
        die 'archive uncompressed data exceeds the 256 MiB safety cap; refusing extraction'
    fi
    if [ ! -f "$TAR_MEASURE_STATUS" ] || [ "$(cat "$TAR_MEASURE_STATUS" 2>/dev/null)" != "0" ]; then
        die 'could not inspect the uncompressed release archive size; refusing extraction'
    fi

    if ! tar -tzf "$TAR_ARCHIVE" >"$TAR_LISTING" 2>/dev/null; then
        die 'downloaded file is not a readable gzip tar archive'
    fi

    TAR_ENTRY_COUNT=$(wc -l <"$TAR_LISTING" | tr -d '[:space:]')
    case $TAR_ENTRY_COUNT in
        ''|*[!0-9]*)
            die 'could not count release archive entries; refusing extraction'
            ;;
    esac
    if [ "$TAR_ENTRY_COUNT" -gt "$TAR_MAX_ENTRIES" ]; then
        die "archive contains $TAR_ENTRY_COUNT entries, exceeding the $TAR_MAX_ENTRIES-entry safety cap; refusing extraction"
    fi

    while IFS= read -r TAR_ENTRY; do
        [ -n "$TAR_ENTRY" ] || continue
        if ! validate_tar_member_path "$TAR_ENTRY"; then
            die "archive contains unsafe path '$TAR_ENTRY'; refusing extraction"
        fi
        if [ "$TAR_ENTRY" = "opensui" ] || [ "$TAR_ENTRY" = "./opensui" ]; then
            TAR_FOUND_BINARY=1
        fi
    done <"$TAR_LISTING"

    [ "$TAR_FOUND_BINARY" -eq 1 ] || die 'archive does not contain the required top-level opensui binary'

    # Fail closed on links, devices, fifos, and other non-regular archive members.
    # Directories and regular files are the only acceptable member types.
    if ! tar -tvzf "$TAR_ARCHIVE" >"$TAR_VERBOSE" 2>/dev/null; then
        die 'could not inspect archive member types; refusing extraction'
    fi
    while IFS= read -r TAR_VERBOSE_LINE; do
        [ -n "$TAR_VERBOSE_LINE" ] || continue
        case $TAR_VERBOSE_LINE in
            -*|d*) ;;
            *) die 'archive contains a non-regular member (link/device/fifo/other); refusing extraction' ;;
        esac
    done <"$TAR_VERBOSE"
}

install_file_atomically() {
    ATOMIC_SOURCE=$1
    ATOMIC_DEST=$2
    ATOMIC_MODE=$3
    case $ATOMIC_DEST in
        */*)
            ATOMIC_DIR=${ATOMIC_DEST%/*}
            [ -n "$ATOMIC_DIR" ] || ATOMIC_DIR=/
            ;;
        *)
            ATOMIC_DIR=.
            ;;
    esac
    mkdir -p "$ATOMIC_DIR" || die "cannot create installation directory $ATOMIC_DIR"
    ATOMIC_TMP=$(mktemp "$ATOMIC_DIR/.opensui-install.XXXXXX") || die "cannot create temporary file in $ATOMIC_DIR"

    if ! cp "$ATOMIC_SOURCE" "$ATOMIC_TMP"; then
        rm -f "$ATOMIC_TMP"
        die "cannot copy $ATOMIC_SOURCE into $ATOMIC_DIR"
    fi
    if ! chmod "$ATOMIC_MODE" "$ATOMIC_TMP"; then
        rm -f "$ATOMIC_TMP"
        die "cannot set permissions on $ATOMIC_TMP"
    fi
    if ! mv -f "$ATOMIC_TMP" "$ATOMIC_DEST"; then
        rm -f "$ATOMIC_TMP"
        die "cannot atomically install $ATOMIC_DEST"
    fi
}

path_contains_dir() {
    case ":$PATH:" in
        *":$1:"*) return 0 ;;
        *) return 1 ;;
    esac
}

escape_double_quoted_path() {
    # shellcheck disable=SC2016  # the final sed pattern intentionally matches a literal backtick
    printf '%s' "$1" | sed -e 's/\\/\\\\/g' -e 's/"/\\"/g' -e 's/\$/\\$/g' -e 's/`/\\`/g'
}

append_line_once() {
    PROFILE_FILE=$1
    PROFILE_LINE=$2
    PROFILE_CREATE=$3

    if [ ! -e "$PROFILE_FILE" ] && [ "$PROFILE_CREATE" != "true" ]; then
        return 0
    fi
    if [ -f "$PROFILE_FILE" ] && grep -Fqx "$PROFILE_LINE" "$PROFILE_FILE" 2>/dev/null; then
        return 0
    fi

    PROFILE_DIR=${PROFILE_FILE%/*}
    [ "$PROFILE_DIR" != "$PROFILE_FILE" ] || PROFILE_DIR=.
    mkdir -p "$PROFILE_DIR" 2>/dev/null || return 1
    {
        printf '\n# OpenSUI binary path\n'
        printf '%s\n' "$PROFILE_LINE"
    } >>"$PROFILE_FILE"
}

update_shell_profiles() {
    [ -n "${HOME:-}" ] || return 0

    ESCAPED_INSTALL_DIR=$(escape_double_quoted_path "$INSTALL_DIR")
    POSIX_PATH_LINE="export PATH=\"$ESCAPED_INSTALL_DIR:\$PATH\""
    FISH_PATH_LINE="set -gx PATH \"$ESCAPED_INSTALL_DIR\" \$PATH"

    # ~/.profile is the portable fallback and is created when absent. Shell-specific
    # files are updated when they already exist (or when fish is the login shell).
    append_line_once "$HOME/.profile" "$POSIX_PATH_LINE" true || warn "could not update $HOME/.profile"
    append_line_once "$HOME/.bashrc" "$POSIX_PATH_LINE" false || warn "could not update $HOME/.bashrc"
    append_line_once "$HOME/.zshrc" "$POSIX_PATH_LINE" false || warn "could not update $HOME/.zshrc"

    FISH_CONFIG="$HOME/.config/fish/config.fish"
    case ${SHELL:-} in
        */fish) append_line_once "$FISH_CONFIG" "$FISH_PATH_LINE" true || warn "could not update $FISH_CONFIG" ;;
        *) append_line_once "$FISH_CONFIG" "$FISH_PATH_LINE" false || warn "could not update $FISH_CONFIG" ;;
    esac
}

find_local_repo() {
    if [ -f "$PWD/Cargo.toml" ] && [ -f "$PWD/crates/opensui-cli/Cargo.toml" ]; then
        (cd "$PWD" && pwd -P)
        return 0
    fi

    case $0 in
        */*)
            SCRIPT_PARENT=${0%/*}
            if [ -n "$SCRIPT_PARENT" ] && [ -f "$SCRIPT_PARENT/../Cargo.toml" ]; then
                (cd "$SCRIPT_PARENT/.." 2>/dev/null && pwd -P)
                return 0
            fi
            ;;
    esac
    return 1
}

build_from_source() {
    if ! have_command cargo; then
        die '--from-source requires cargo; install Rust or omit --from-source to use a release binary'
    fi

    if SOURCE_ROOT=$(find_local_repo); then
        printf 'Using local source checkout: %s\n' "$SOURCE_ROOT"
    else
        have_command git || die '--from-source outside a checkout requires git'
        SOURCE_ROOT="$TMP_WORK/source"
        printf 'Cloning %s for source build...\n' "$GITHUB_REPO"
        git clone --depth 1 "https://github.com/$GITHUB_REPO.git" "$SOURCE_ROOT" >/dev/null 2>&1 ||
            die "could not clone https://github.com/$GITHUB_REPO.git"
    fi

    EMBED_FEATURE=false
    if have_command pnpm && [ -f "$SOURCE_ROOT/apps/web-ui/package.json" ]; then
        printf 'Building Web UI for embedded release binary...\n'
        if (cd "$SOURCE_ROOT/apps/web-ui" && pnpm install --frozen-lockfile >/dev/null && pnpm build >/dev/null); then
            if grep -Eq '^embed-web-ui[[:space:]]*=' "$SOURCE_ROOT/crates/opensui-cli/Cargo.toml" 2>/dev/null; then
                EMBED_FEATURE=true
            else
                warn 'Web UI built, but this checkout does not declare the opensui-cli embed-web-ui feature; building without it'
            fi
        else
            warn 'Web UI build failed; continuing with a non-embedded CLI build'
        fi
    elif [ -f "$SOURCE_ROOT/apps/web-ui/package.json" ]; then
        warn 'pnpm is unavailable, so the embedded Web UI could not be built; install pnpm and rebuild for the full release UI'
    fi

    printf 'Building opensui release binary (this can take several minutes)...\n'
    if [ "$EMBED_FEATURE" = "true" ]; then
        (cd "$SOURCE_ROOT" && cargo build --release --locked --bin opensui --features embed-web-ui) ||
            die 'cargo release build with --features embed-web-ui failed'
    else
        (cd "$SOURCE_ROOT" && cargo build --release --locked --bin opensui) || die 'cargo release build failed'
    fi

    BUILT_BINARY="$SOURCE_ROOT/target/release/opensui"
    [ -f "$BUILT_BINARY" ] || die "cargo completed but $BUILT_BINARY is missing"
    [ -x "$BUILT_BINARY" ] || chmod 0755 "$BUILT_BINARY"
}

print_detection() {
    printf 'OS=%s\n' "$OS"
    printf 'ARCH=%s\n' "$ARCH"
    printf 'TARGET=%s\n' "$TARGET"
    printf 'IS_CONTAINER=%s\n' "$IS_CONTAINER"
    printf 'IS_WSL=%s\n' "$IS_WSL"
    printf 'IS_SSH=%s\n' "$IS_SSH"
    printf 'IS_CI=%s\n' "$IS_CI"
    printf 'HAS_DISPLAY=%s\n' "$HAS_DISPLAY"
    printf 'HAS_SYSTEMD=%s\n' "$HAS_SYSTEMD"
    printf 'HAS_LAUNCHD=%s\n' "$HAS_LAUNCHD"
    printf 'PROFILE=%s\n' "$PROFILE"
    printf 'MODE=%s\n' "$MODE"
    printf 'SERVICE_MANAGER=%s\n' "$SERVICE_MANAGER"
}

print_dry_run_plan() {
    if [ -n "$VERSION" ]; then
        PLAN_VERSION=$VERSION
        PLAN_ARCHIVE="opensui-$VERSION-$TARGET.tar.gz"
        PLAN_CHECKSUM_URL="$RELEASE_BASE_URL/download/$VERSION/$CHECKSUM_MANIFEST"
        PLAN_ARCHIVE_URL="$RELEASE_BASE_URL/download/$VERSION/$PLAN_ARCHIVE"
    else
        PLAN_VERSION='<latest release>'
        PLAN_ARCHIVE="opensui-v<resolved>-$TARGET.tar.gz"
        PLAN_CHECKSUM_URL="$RELEASE_BASE_URL/latest/download/$CHECKSUM_MANIFEST"
        PLAN_ARCHIVE_URL="$RELEASE_BASE_URL/latest/download/<resolved archive>"
    fi

    if [ "$FROM_SOURCE" = "true" ]; then
        PLAN_SOURCE='build from local checkout or git clone with cargo build --release --locked --bin opensui'
    else
        PLAN_SOURCE='download verified release archive'
    fi

    printf 'DRY_RUN=true\n'
    print_detection
    printf 'REQUESTED_MODE=%s\n' "$MODE_INPUT"
    printf 'VERSION=%s\n' "$PLAN_VERSION"
    printf 'INSTALL_DIR=%s\n' "$INSTALL_DIR"
    printf 'INSTALL_BIN=%s\n' "$INSTALL_BIN"
    printf 'INSTALL_SOURCE=%s\n' "$PLAN_SOURCE"
    printf 'CHECKSUM_URL=%s\n' "$PLAN_CHECKSUM_URL"
    printf 'ARCHIVE_NAME=%s\n' "$PLAN_ARCHIVE"
    printf 'ARCHIVE_URL=%s\n' "$PLAN_ARCHIVE_URL"
    printf 'MODIFY_PATH=%s\n' "$MODIFY_PATH"
    printf 'SERVICE_REQUEST=%s\n' "$SERVICE_REQUEST"
    printf 'ASSUME_YES=%s\n' "$ASSUME_YES"
    printf 'SERVICE_MANAGER=%s\n' "$SERVICE_MANAGER"
    printf 'SYSTEM_INSTALL=%s\n' "$SYSTEM_INSTALL"
    if [ "$SYSTEM_INSTALL" = "true" ]; then
        printf 'SYSTEM_SERVICE_USER=opensui\n'
    fi
    if [ "$SYSTEM_INSTALL" = "true" ]; then
        printf 'SIGNIN_COMMAND=%s --data-dir /var/lib/opensui link --wait 30\n' "$INSTALL_BIN"
    elif [ "$PROFILE" = "desktop" ]; then
        printf 'SIGNIN_COMMAND=%s open --wait 30\n' "$INSTALL_BIN"
    else
        printf 'SIGNIN_COMMAND=%s link --wait 30\n' "$INSTALL_BIN"
    fi
    printf 'DESKTOP_ASSET=%s\n' "$(desktop_asset_name_or_none)"
    printf '\nOpenSUI installation plan (no files will be downloaded or changed):\n'
    if [ "$FROM_SOURCE" = "true" ]; then
        printf '  1. Locate the current checkout or clone https://github.com/%s.git\n' "$GITHUB_REPO"
        printf '  2. Build apps/web-ui with pnpm when available and enable --features embed-web-ui when supported\n'
        printf '  3. Run cargo build --release --locked --bin opensui\n'
    else
        printf '  1. Download %s\n' "$PLAN_CHECKSUM_URL"
        printf '  2. Download %s\n' "$PLAN_ARCHIVE_URL"
        printf '  3. Verify the exact SHA256SUMS.txt entry before extraction\n'
        printf '  4. Reject unsafe archive paths and non-regular archive members\n'
    fi
    printf '  5. Install %s atomically with mode 0755\n' "$INSTALL_BIN"
    if [ "$MODE" = "desktop" ]; then
        printf '  6. Check for an optional verified desktop artifact; otherwise use the built-in Web UI PWA\n'
    fi
    if [ "$MODIFY_PATH" = "true" ]; then
        printf '  7. Idempotently update shell profiles if %s is not already in PATH\n' "$INSTALL_DIR"
    else
        printf '  7. Leave shell profiles unchanged\n'
    fi
    printf '  8. Run %s init\n' "$INSTALL_BIN"
    if [ "$SYSTEM_INSTALL" = "true" ]; then
        printf '  9. If service installation runs, ensure the unprivileged opensui system account exists and execute: %s service install --system --service-user opensui --start\n' "$INSTALL_BIN"
    else
        printf '  9. Install/start the service only when requested or accepted at an interactive prompt\n'
    fi
}

desktop_asset_name_or_none() {
    if [ "$MODE" != "desktop" ]; then
        printf 'none\n'
        return 0
    fi
    if [ -z "$VERSION" ]; then
        DESKTOP_VERSION_PART='v<resolved>'
    else
        DESKTOP_VERSION_PART=$VERSION
    fi

    if [ "$OS" = "darwin" ]; then
        printf 'opensui-desktop-%s-%s-apple-darwin.dmg\n' "$DESKTOP_VERSION_PART" "$ARCH"
    elif [ "$OS" = "linux" ] && [ "$ARCH" = "x86_64" ]; then
        printf 'opensui-desktop-%s-x86_64-unknown-linux-gnu.AppImage\n' "$DESKTOP_VERSION_PART"
    else
        printf 'none\n'
    fi
}

manifest_has_file() {
    awk -v want="$2" '$2 == want { found=1 } END { exit(found ? 0 : 1) }' "$1"
}

release_download_failed() {
    FAILED_URL=$1
    cat >&2 <<EOF2
error: could not download the OpenSUI release asset:
  $FAILED_URL

This usually means the requested release tag has not been published yet, the
release asset is missing, or the network/release host is unreachable.

Build from source instead with one of:
  sh scripts/install.sh --from-source
  curl -fsSL https://raw.githubusercontent.com/$GITHUB_REPO/main/scripts/install.sh | sh -s -- --from-source

Or choose a published release explicitly:
  sh scripts/install.sh --version vX.Y.Z
EOF2
    exit 1
}

install_desktop_artifact_if_available() {
    [ "$MODE" = "desktop" ] || return 0

    DESKTOP_ASSET=$(desktop_asset_name_or_none)
    if [ "$DESKTOP_ASSET" = "none" ]; then
        printf "No desktop bundle exists for this platform. The CLI includes the Web UI PWA; run \`opensui serve\` and open http://127.0.0.1:4310/.\n"
        return 0
    fi

    if ! manifest_has_file "$CHECKSUM_FILE" "$DESKTOP_ASSET"; then
        printf "No desktop bundle is published in this release. The CLI includes the Web UI PWA; run \`opensui serve\` and open http://127.0.0.1:4310/.\n"
        return 0
    fi

    DESKTOP_URL="$RELEASE_BASE_URL/download/$VERSION/$DESKTOP_ASSET"
    DESKTOP_ARCHIVE="$TMP_WORK/$DESKTOP_ASSET"
    printf 'Downloading optional desktop artifact %s...\n' "$DESKTOP_ASSET"
    if ! download_file "$DESKTOP_URL" "$DESKTOP_ARCHIVE"; then
        warn "desktop artifact '$DESKTOP_ASSET' is listed but could not be downloaded; continuing with CLI/Web UI installation"
        return 0
    fi
    verify_file_sha256 "$DESKTOP_ARCHIVE" "$DESKTOP_ASSET" "$CHECKSUM_FILE"

    case $DESKTOP_ASSET in
        *.AppImage)
            install_file_atomically "$DESKTOP_ARCHIVE" "$INSTALL_DIR/opensui-desktop" 0755
            printf 'Desktop AppImage installed: %s\n' "$INSTALL_DIR/opensui-desktop"
            ;;
        *.dmg)
            if [ -d "$HOME/Downloads" ] && [ -w "$HOME/Downloads" ]; then
                DESKTOP_DEST_DIR="$HOME/Downloads"
            else
                DESKTOP_DEST_DIR="$HOME/.opensui/desktop"
            fi
            install_file_atomically "$DESKTOP_ARCHIVE" "$DESKTOP_DEST_DIR/$DESKTOP_ASSET" 0644
            printf 'Desktop DMG downloaded: %s\n' "$DESKTOP_DEST_DIR/$DESKTOP_ASSET"
            printf 'Open it with: open %s\n' "$DESKTOP_DEST_DIR/$DESKTOP_ASSET"
            ;;
    esac
}

detect_environment() {
    OS_RAW=$(uname -s 2>/dev/null || printf 'unknown')
    case $OS_RAW in
        Linux) OS=linux ;;
        Darwin) OS=darwin ;;
        *) die "unsupported operating system '$OS_RAW' (use install.ps1 on Windows)" ;;
    esac

    ARCH_RAW=$(uname -m 2>/dev/null || printf 'unknown')
    case $ARCH_RAW in
        x86_64|amd64) ARCH=x86_64 ;;
        aarch64|arm64) ARCH=aarch64 ;;
        *) die "unsupported CPU architecture '$ARCH_RAW'" ;;
    esac

    if [ "$OS" = "linux" ]; then
        TARGET="$ARCH-unknown-linux-gnu"
    else
        TARGET="$ARCH-apple-darwin"
    fi

    IS_CONTAINER=false
    if [ -n "${OPENSUI_TEST_CONTAINER:-}" ]; then
        if is_truthy_override "$OPENSUI_TEST_CONTAINER"; then
            IS_CONTAINER=true
        elif is_falsy_override "$OPENSUI_TEST_CONTAINER"; then
            IS_CONTAINER=false
        fi
    elif [ -f /.dockerenv ] || [ -f /run/.containerenv ] || [ -n "${container:-}" ]; then
        IS_CONTAINER=true
    elif [ -r /proc/1/cgroup ] && grep -qiE 'docker|kubepods|containerd|podman|libpod|buildkit' /proc/1/cgroup 2>/dev/null; then
        IS_CONTAINER=true
    fi

    IS_WSL=false
    if [ -n "${OPENSUI_TEST_WSL:-}" ]; then
        if is_truthy_override "$OPENSUI_TEST_WSL"; then
            IS_WSL=true
        elif is_falsy_override "$OPENSUI_TEST_WSL"; then
            IS_WSL=false
        fi
    elif [ -n "${WSL_DISTRO_NAME:-}" ] || [ -n "${WSL_INTEROP:-}" ]; then
        IS_WSL=true
    elif [ -r /proc/version ] && grep -qi microsoft /proc/version 2>/dev/null; then
        IS_WSL=true
    fi

    IS_SSH=false
    if [ -n "${SSH_CONNECTION:-}" ] || [ -n "${SSH_CLIENT:-}" ] || [ -n "${SSH_TTY:-}" ]; then
        IS_SSH=true
    fi

    IS_CI=false
    if is_truthy_override "${CI:-}" || is_truthy_override "${GITHUB_ACTIONS:-}"; then
        IS_CI=true
    fi

    HAS_DISPLAY=false
    if [ "$IS_CI" != "true" ] && { [ -n "${DISPLAY:-}" ] || [ -n "${WAYLAND_DISPLAY:-}" ]; }; then
        HAS_DISPLAY=true
    fi

    HAS_SYSTEMD=false
    if [ "$OS" = "linux" ] && have_command systemctl && [ -d /run/systemd/system ]; then
        HAS_SYSTEMD=true
    fi

    HAS_LAUNCHD=false
    if [ "$OS" = "darwin" ] && have_command launchctl; then
        HAS_LAUNCHD=true
    fi

    if [ "$IS_CONTAINER" = "true" ]; then
        PROFILE=container
    elif [ "$IS_WSL" = "true" ]; then
        PROFILE=wsl
    elif [ "$IS_CI" = "true" ]; then
        PROFILE=headless-server
    elif [ "$IS_SSH" = "true" ]; then
        PROFILE=headless-server
    elif [ "$OS" = "darwin" ]; then
        PROFILE=desktop
    elif [ "$HAS_DISPLAY" = "true" ]; then
        PROFILE=desktop
    else
        PROFILE=headless-server
    fi

    case $MODE_INPUT in
        auto)
            if [ "$PROFILE" = "desktop" ]; then
                MODE=desktop
            else
                MODE=server
            fi
            ;;
        server|cli|desktop)
            MODE=$MODE_INPUT
            ;;
        *)
            die "invalid mode '$MODE_INPUT' (expected auto, server, desktop, or cli)"
            ;;
    esac

    SERVICE_MANAGER=none
    if [ "$HAS_SYSTEMD" = "true" ]; then
        SERVICE_MANAGER=systemd
    elif [ "$HAS_LAUNCHD" = "true" ]; then
        SERVICE_MANAGER=launchd
    fi
}

ensure_opensui_system_service_user() {
    [ "$OS" = "linux" ] || die '--system --service is supported only for system systemd units on Linux; omit --system for the macOS user LaunchAgent'
    if [ "$(id -u 2>/dev/null || printf 1000)" != "0" ]; then
        die '--system --service requires root privileges so the system unit can run as the dedicated unprivileged opensui account'
    fi
    if id -u opensui >/dev/null 2>&1; then
        return 0
    fi

    printf 'Creating dedicated unprivileged opensui service account...\n'
    if have_command useradd; then
        useradd --system --create-home --home-dir /var/lib/opensui --shell /usr/sbin/nologin opensui ||
            die 'could not create the opensui system account with useradd'
    elif have_command adduser; then
        adduser -S -D -h /var/lib/opensui -s /usr/sbin/nologin opensui ||
            die 'could not create the opensui system account with adduser'
    else
        die 'neither useradd nor adduser is available; create the unprivileged opensui system account manually and retry'
    fi
    id -u opensui >/dev/null 2>&1 || die 'the opensui system account is still missing after account creation'
}

interactive_tty() {
    [ -t 0 ] && [ -t 1 ]
}

cleanup() {
    if [ -n "${TMP_WORK:-}" ] && [ -d "$TMP_WORK" ]; then
        rm -rf "$TMP_WORK"
    fi
}
trap cleanup EXIT INT TERM

MODE_INPUT=${OPENSUI_INSTALL_MODE:-auto}
VERSION=${OPENSUI_VERSION:-}
PREFIX_INPUT=${OPENSUI_INSTALL_DIR:-}
SYSTEM_INSTALL=false
SERVICE_REQUEST=auto
FROM_SOURCE=false
MODIFY_PATH=true
ASSUME_YES=false
DRY_RUN=false
DETECT_ONLY=false

while [ "$#" -gt 0 ]; do
    case $1 in
        --mode)
            [ "$#" -ge 2 ] || die '--mode requires a value'
            MODE_INPUT=$2
            shift 2
            ;;
        --mode=*) MODE_INPUT=${1#--mode=}; shift ;;
        --version)
            [ "$#" -ge 2 ] || die '--version requires a value'
            VERSION=$2
            shift 2
            ;;
        --version=*) VERSION=${1#--version=}; shift ;;
        --prefix)
            [ "$#" -ge 2 ] || die '--prefix requires a value'
            PREFIX_INPUT=$2
            shift 2
            ;;
        --prefix=*) PREFIX_INPUT=${1#--prefix=}; shift ;;
        --system) SYSTEM_INSTALL=true; shift ;;
        --service) SERVICE_REQUEST=yes; shift ;;
        --no-service) SERVICE_REQUEST=no; shift ;;
        --from-source) FROM_SOURCE=true; shift ;;
        --no-modify-path) MODIFY_PATH=false; shift ;;
        # --yes is retained for installer compatibility; service installation is now non-interactive.
        --yes|-y) ASSUME_YES=true; shift ;;
        --dry-run) DRY_RUN=true; shift ;;
        --detect-only) DETECT_ONLY=true; shift ;;
        --help|-h) usage; exit 0 ;;
        --)
            shift
            [ "$#" -eq 0 ] || die "unexpected positional argument '$1'"
            ;;
        *)
            die "unknown option '$1' (use --help)"
            ;;
    esac
done

MODE_INPUT=$(printf '%s' "$MODE_INPUT" | tr '[:upper:]' '[:lower:]')
case $MODE_INPUT in
    auto|server|desktop|cli) ;;
    *) die "invalid mode '$MODE_INPUT' (expected auto, server, desktop, or cli)" ;;
esac

if [ -n "$VERSION" ]; then
    case $VERSION in
        v*) ;;
        *) VERSION="v$VERSION" ;;
    esac
    validate_version "$VERSION"
fi

if [ "${OPENSUI_INSTALL_BASE_URL+x}" = "x" ]; then
    [ -n "$OPENSUI_INSTALL_BASE_URL" ] || die 'OPENSUI_INSTALL_BASE_URL is set but empty'
    EXPLICIT_BASE_URL=true
    RELEASE_BASE_URL=$OPENSUI_INSTALL_BASE_URL
else
    EXPLICIT_BASE_URL=false
    RELEASE_BASE_URL=$DEFAULT_RELEASE_BASE_URL
fi
while [ "${RELEASE_BASE_URL%/}" != "$RELEASE_BASE_URL" ]; do
    RELEASE_BASE_URL=${RELEASE_BASE_URL%/}
done
validate_release_base_url "$RELEASE_BASE_URL"
ALLOW_LOOPBACK_HTTP=false
if [ "$EXPLICIT_BASE_URL" = "true" ] && is_loopback_http_url "$RELEASE_BASE_URL"; then
    ALLOW_LOOPBACK_HTTP=true
fi

detect_environment

if [ -z "$PREFIX_INPUT" ]; then
    if [ "$SYSTEM_INSTALL" = "true" ] || [ "$(id -u 2>/dev/null || printf 1000)" = "0" ]; then
        INSTALL_DIR=/usr/local/bin
    else
        [ -n "${HOME:-}" ] || die 'HOME is not set; pass --prefix explicitly'
        INSTALL_DIR="$HOME/.local/bin"
    fi
else
    INSTALL_DIR=$(expand_user_path "$PREFIX_INPUT")
fi
INSTALL_DIR=$(normalize_prefix "$INSTALL_DIR")
INSTALL_BIN="$INSTALL_DIR/opensui"

if [ "$DETECT_ONLY" = "true" ]; then
    print_detection
    exit 0
fi

if [ "$DRY_RUN" = "true" ]; then
    print_dry_run_plan
    exit 0
fi

if [ "$SYSTEM_INSTALL" = "true" ] && [ "$SERVICE_REQUEST" = "yes" ] && [ "$(id -u 2>/dev/null || printf 1000)" != "0" ]; then
    die '--system --service requires root privileges so the system unit can run as the dedicated unprivileged opensui account'
fi

TMP_WORK=$(mktemp -d "${TMPDIR:-/tmp}/opensui-install.XXXXXX") || die 'could not create a temporary directory'
chmod 0700 "$TMP_WORK" 2>/dev/null || true

if [ "$FROM_SOURCE" = "true" ]; then
    BUILT_BINARY=
    build_from_source
    BINARY_SOURCE=$BUILT_BINARY
else
    have_command tar || die 'tar is required to extract the release archive'

    CHECKSUM_FILE="$TMP_WORK/$CHECKSUM_MANIFEST"
    if [ -n "$VERSION" ]; then
        CHECKSUM_URL="$RELEASE_BASE_URL/download/$VERSION/$CHECKSUM_MANIFEST"
    else
        CHECKSUM_URL="$RELEASE_BASE_URL/latest/download/$CHECKSUM_MANIFEST"
    fi

    printf 'Downloading OpenSUI checksum manifest...\n'
    if ! download_file "$CHECKSUM_URL" "$CHECKSUM_FILE"; then
        release_download_failed "$CHECKSUM_URL"
    fi

    if [ -z "$VERSION" ]; then
        VERSION=$(awk -v prefix='opensui-v' -v suffix="-$TARGET.tar.gz" '
            {
                file = $2
                lp = length(prefix)
                ls = length(suffix)
                if (substr(file, 1, lp) == prefix && length(file) > lp + ls && substr(file, length(file) - ls + 1) == suffix) {
                    print substr(file, lp + 1, length(file) - lp - ls)
                    exit
                }
            }
        ' "$CHECKSUM_FILE")
        [ -n "$VERSION" ] || die "latest release checksum manifest does not contain an $TARGET archive"
        VERSION="v$VERSION"
        validate_version "$VERSION"
        printf 'Resolved latest release: %s\n' "$VERSION"
    fi

    ARCHIVE_NAME="opensui-$VERSION-$TARGET.tar.gz"
    ARCHIVE_FILE="$TMP_WORK/$ARCHIVE_NAME"
    ARCHIVE_URL="$RELEASE_BASE_URL/download/$VERSION/$ARCHIVE_NAME"

    printf 'Downloading %s...\n' "$ARCHIVE_NAME"
    if ! download_file "$ARCHIVE_URL" "$ARCHIVE_FILE"; then
        release_download_failed "$ARCHIVE_URL"
    fi

    verify_file_sha256 "$ARCHIVE_FILE" "$ARCHIVE_NAME" "$CHECKSUM_FILE"
    printf 'SHA-256 checksum verified.\n'

    validate_tar_archive "$ARCHIVE_FILE"
    EXTRACT_DIR="$TMP_WORK/extract"
    mkdir -p "$EXTRACT_DIR"
    if ! tar -xzf "$ARCHIVE_FILE" -C "$EXTRACT_DIR"; then
        die 'archive extraction failed'
    fi
    if [ -h "$EXTRACT_DIR/opensui" ] || [ ! -f "$EXTRACT_DIR/opensui" ]; then
        die 'extracted opensui is not a regular file; refusing installation'
    fi
    BINARY_SOURCE="$EXTRACT_DIR/opensui"
fi

install_file_atomically "$BINARY_SOURCE" "$INSTALL_BIN" 0755
printf 'Installed: %s\n' "$INSTALL_BIN"

if [ "$FROM_SOURCE" != "true" ]; then
    install_desktop_artifact_if_available
fi

PATH_ALREADY=false
if path_contains_dir "$INSTALL_DIR"; then
    PATH_ALREADY=true
fi
if [ "$MODIFY_PATH" = "true" ] && [ "$PATH_ALREADY" = "false" ]; then
    update_shell_profiles
fi

printf 'Initializing OpenSUI data directory...\n'
if ! "$INSTALL_BIN" init --no-next-steps; then
    die "'$INSTALL_BIN init' failed"
fi

INSTALL_SERVICE=false
if [ "$SERVICE_REQUEST" = "yes" ]; then
    INSTALL_SERVICE=true
elif [ "$SERVICE_REQUEST" = "auto" ]; then
    if { [ "$PROFILE" = "headless-server" ] || [ "$PROFILE" = "desktop" ]; } \
        && [ "$SERVICE_MANAGER" != "none" ] \
        && [ "$IS_CI" != "true" ] \
        && [ "$IS_CONTAINER" != "true" ]; then
        INSTALL_SERVICE=true
    fi
fi

if [ "$INSTALL_SERVICE" = "true" ]; then
    [ "$SERVICE_MANAGER" != "none" ] || die '--service was requested, but neither systemd nor launchd is available'
    printf 'Installing and starting OpenSUI %s service...\n' "$SERVICE_MANAGER"
    if [ "$SYSTEM_INSTALL" = "true" ]; then
        ensure_opensui_system_service_user
        if ! "$INSTALL_BIN" service install --system --service-user opensui --start; then
            die "'$INSTALL_BIN service install --system --service-user opensui --start' failed"
        fi
    elif ! "$INSTALL_BIN" service install --start; then
        die "'$INSTALL_BIN service install --start' failed"
    fi
    if [ "$SYSTEM_INSTALL" = "true" ]; then
        if ! "$INSTALL_BIN" --data-dir /var/lib/opensui link --wait 30; then
            printf "OpenSUI is starting. Run \`opensui link\` in a moment to get your sign-in link.\n"
        fi
    elif [ "$PROFILE" = "desktop" ]; then
        if ! "$INSTALL_BIN" open --wait 30; then
            printf "OpenSUI is starting. Run \`opensui link\` in a moment to get your sign-in link.\n"
        fi
    else
        if ! "$INSTALL_BIN" link --wait 30; then
            printf "OpenSUI is starting. Run \`opensui link\` in a moment to get your sign-in link.\n"
        fi
    fi
fi

printf '\nOpenSUI installation complete.\n'
printf 'Binary: %s\n' "$INSTALL_BIN"
if [ "$PATH_ALREADY" = "false" ] && [ "$MODIFY_PATH" = "false" ]; then
    printf 'PATH updates were disabled; add this directory manually: %s\n' "$INSTALL_DIR"
elif [ "$PATH_ALREADY" = "false" ]; then
    printf "Open a new shell, or run: export PATH=\"%s:\\$PATH\"\n" "$INSTALL_DIR"
fi

printf '\nNext steps:\n'
if [ "$INSTALL_SERVICE" = "true" ]; then
    printf '  opensui link   (print a fresh one-click sign-in link)\n'
else
    printf '  Start OpenSUI: opensui serve   (it prints a link that signs you in)\n'
    printf '  Then run: opensui link\n'
fi
