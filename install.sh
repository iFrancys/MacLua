#!/bin/bash
# ==============================================================================
# MacLua - 100% Native Rust Plug & Play Installer for macOS (Apple Silicon & Intel)
# ==============================================================================
# Supports three modes automatically:
#   1. Prebuilt binary shipped alongside this script (Installer .dmg / .zip / tarball)
#   2. Local source build (git clone / installable source archive with Cargo)
#   3. One-line remote install (`curl -fsSL .../install.sh | bash`) downloading
#      the official universal binary from GitHub Releases with SHA-256 verification.
# ==============================================================================

set -euo pipefail

REPO_SLUG="iFrancys/MacLua"
INSTALL_DIR="$HOME/Library/Application Support/MacLua/bin"
INSTALLED_BIN="$INSTALL_DIR/maclua"
LEGACY_PLIST="$HOME/Library/LaunchAgents/dev.maclua.bridge.plist"
PREBUILT_BIN="${MACLUA_PREBUILT_BIN:-}"
FORCE_SOURCE=0

for arg in "$@"; do
    case "$arg" in
        --from-source) FORCE_SOURCE=1 ;;
    esac
done

SCRIPT_DIR=""
if [ -n "${BASH_SOURCE[0]:-}" ] && [ -f "${BASH_SOURCE[0]}" ]; then
    SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
fi

BOLD="\033[1m"
GREEN="\033[32m"
BLUE="\033[34m"
YELLOW="\033[33m"
RED="\033[31m"
CYAN="\033[36m"
RESET="\033[0m"

log_info()    { echo -e "${BLUE}${BOLD}[MacLua]${RESET} $1"; }
log_success() { echo -e "${GREEN}${BOLD}[MacLua] ✓${RESET} $1"; }
log_warn()    { echo -e "${YELLOW}${BOLD}[MacLua] ⚠${RESET} $1"; }
log_error()   { echo -e "${RED}${BOLD}[MacLua] ✗${RESET} $1" >&2; }

TMP_WORK=""
cleanup() {
    if [ -n "$TMP_WORK" ] && [ -d "$TMP_WORK" ]; then
        rm -rf "$TMP_WORK"
    fi
}
trap cleanup EXIT

echo -e "${CYAN}${BOLD}"
echo "  __  __            _               "
echo " |  \/  |          | |              "
echo " | \  / | __ _  ___| |    _   _  __ "
echo " | |\/| |/ _\` |/ __| |   | | | |/ _\`|"
echo " | |  | | (_| | (__| |___| |_| | (_| |"
echo " |_|  |_|\__,_|\___|______\__,_|\__,_|"
echo -e "${RESET}"
echo -e "${BOLD}100% Native Rust Steam Manager for macOS${RESET}\n"

# 1. Verify macOS
OS_NAME="$(uname -s)"
if [ "$OS_NAME" != "Darwin" ]; then
    log_error "MacLua is designed exclusively for macOS. Detected: $OS_NAME"
    exit 1
fi
ARCH="$(uname -m)"
log_success "Operating System: macOS ($ARCH)"

# 2. Check Steam installation
log_info "Checking Steam installation..."
STEAM_APP="/Applications/Steam.app"
STEAM_USER_DIR="$HOME/Library/Application Support/Steam"
if [ ! -d "$STEAM_APP" ] && [ ! -d "$STEAM_USER_DIR" ]; then
    log_warn "Steam was not found in default locations (/Applications/Steam.app)."
else
    log_success "Steam for macOS detected."
fi

# 3. Resolve or build the native Rust binary
SOURCE_BIN=""

if [ "$FORCE_SOURCE" -eq 0 ]; then
    if [ -n "$PREBUILT_BIN" ] && [ -x "$PREBUILT_BIN" ]; then
        SOURCE_BIN="$PREBUILT_BIN"
        log_success "Using bundled universal MacLua binary."
    elif [ -n "$SCRIPT_DIR" ] && [ -x "$SCRIPT_DIR/bin/maclua" ]; then
        SOURCE_BIN="$SCRIPT_DIR/bin/maclua"
        log_success "Using prebuilt binary from $SOURCE_BIN"
    elif [ -n "$SCRIPT_DIR" ] && [ -x "$SCRIPT_DIR/maclua" ] && [ ! -d "$SCRIPT_DIR/maclua" ]; then
        SOURCE_BIN="$SCRIPT_DIR/maclua"
        log_success "Using prebuilt binary from $SOURCE_BIN"
    fi
fi

# Build from source if inside a source tree with Cargo available
if [ -z "$SOURCE_BIN" ] && [ -n "$SCRIPT_DIR" ] && [ -f "$SCRIPT_DIR/rust/Cargo.toml" ]; then
    if ! command -v cargo &>/dev/null && [ -x "$HOME/.cargo/bin/cargo" ]; then
        export PATH="$HOME/.cargo/bin:$PATH"
    fi
    if command -v cargo &>/dev/null; then
        log_info "Found $(rustc --version) — building native Rust release binary (LTO, stripped)..."
        cargo build --manifest-path "$SCRIPT_DIR/rust/Cargo.toml" --release
        BUILT_BIN="$SCRIPT_DIR/rust/target/release/maclua"
        if [ ! -x "$BUILT_BIN" ]; then
            log_error "Build succeeded but binary not found at $BUILT_BIN"
            exit 1
        fi
        SOURCE_BIN="$BUILT_BIN"
        log_success "Built release binary: $SOURCE_BIN"
    elif [ "$FORCE_SOURCE" -eq 1 ]; then
        log_error "Rust / Cargo is required for --from-source."
        echo "Install Rust via: curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh"
        exit 1
    else
        log_warn "Rust / Cargo not found locally — downloading prebuilt universal binary from GitHub Releases..."
    fi
fi

# Download official universal binary from latest GitHub Release (one-line curl | bash or no-Cargo fallback)
if [ -z "$SOURCE_BIN" ]; then
    TMP_WORK="$(mktemp -d "${TMPDIR:-/tmp}/maclua-install.XXXXXX")"
    ARCHIVE_NAME="MacLua-macOS-universal.tar.gz"
    BASE_URL="https://github.com/${REPO_SLUG}/releases/latest/download"

    log_info "Downloading official universal macOS binary from GitHub Releases..."
    if ! curl -fsSL --retry 2 --connect-timeout 15 -o "$TMP_WORK/$ARCHIVE_NAME" "$BASE_URL/$ARCHIVE_NAME"; then
        log_error "Could not download $BASE_URL/$ARCHIVE_NAME"
        echo "If you want to build locally from source instead, install Rust and run ./install.sh --from-source."
        exit 1
    fi

    if curl -fsSL --connect-timeout 10 -o "$TMP_WORK/SHA256SUMS.txt" "$BASE_URL/SHA256SUMS.txt" 2>/dev/null; then
        EXPECTED_SHA="$(awk -v name="$ARCHIVE_NAME" '$2 == name || $2 == "*"name {print $1; exit}' "$TMP_WORK/SHA256SUMS.txt")"
        if [ -n "$EXPECTED_SHA" ]; then
            ACTUAL_SHA="$(shasum -a 256 "$TMP_WORK/$ARCHIVE_NAME" | awk '{print $1}')"
            if [ "$EXPECTED_SHA" != "$ACTUAL_SHA" ]; then
                log_error "SHA-256 checksum mismatch for $ARCHIVE_NAME (expected $EXPECTED_SHA, got $ACTUAL_SHA)"
                exit 1
            fi
            log_success "SHA-256 checksum verified."
        fi
    fi

    tar -xzf "$TMP_WORK/$ARCHIVE_NAME" -C "$TMP_WORK"
    if [ -x "$TMP_WORK/maclua" ]; then
        SOURCE_BIN="$TMP_WORK/maclua"
    elif [ -x "$TMP_WORK/bin/maclua" ]; then
        SOURCE_BIN="$TMP_WORK/bin/maclua"
    else
        log_error "Extracted release archive did not contain maclua binary."
        exit 1
    fi
    log_success "Downloaded universal binary cleanly."
fi

# 4. Stop any running bridge LaunchAgent before swapping binary
if [ -f "$LEGACY_PLIST" ]; then
    log_info "Stopping existing bridge LaunchAgent before upgrading..."
    /bin/launchctl unload "$LEGACY_PLIST" 2>/dev/null || true
fi

# 5. Install standalone binary into ~/Library/Application Support/MacLua/bin/maclua
mkdir -p "$INSTALL_DIR"
chmod 700 "$HOME/Library/Application Support/MacLua" 2>/dev/null || true
TMP_BIN="$INSTALL_DIR/.maclua.install.$$"
cp "$SOURCE_BIN" "$TMP_BIN"
chmod 755 "$TMP_BIN"
/usr/bin/xattr -dr com.apple.quarantine "$TMP_BIN" 2>/dev/null || true
/usr/bin/codesign --force --sign - -- "$TMP_BIN" 2>/dev/null || true
mv -f "$TMP_BIN" "$INSTALLED_BIN"
log_success "Installed standalone binary at: $INSTALLED_BIN"

# 6. Setup global CLI symlink
BIN_DIR="$HOME/.local/bin"
mkdir -p "$BIN_DIR"
SYMLINK_PATH="$BIN_DIR/maclua"
rm -f "$SYMLINK_PATH"
ln -s "$INSTALLED_BIN" "$SYMLINK_PATH"
log_success "Linked CLI command at: $SYMLINK_PATH"

if [[ ":$PATH:" != *":$HOME/.local/bin:"* ]]; then
    SHELL_RC=""
    if [ -f "$HOME/.zshrc" ]; then
        SHELL_RC="$HOME/.zshrc"
    elif [ -f "$HOME/.bash_profile" ]; then
        SHELL_RC="$HOME/.bash_profile"
    elif [ -f "$HOME/.bashrc" ]; then
        SHELL_RC="$HOME/.bashrc"
    else
        SHELL_RC="$HOME/.zshrc"
        touch "$SHELL_RC"
    fi

    if [ -n "$SHELL_RC" ] && ! grep -q 'HOME/.local/bin' "$SHELL_RC"; then
        echo -e '\n# MacLua CLI\nexport PATH="$HOME/.local/bin:$PATH"' >> "$SHELL_RC"
        log_success "Added ~/.local/bin to PATH in $(basename "$SHELL_RC")"
    fi
fi

if [ -w "/usr/local/bin" ]; then
    ln -sf "$INSTALLED_BIN" "/usr/local/bin/maclua" 2>/dev/null || true
fi

# 7. Enable Steam CEF integration, start native Rust LaunchAgent, and reconcile licenses
log_info "Configuring Steam CEF integration & native Rust LaunchAgent..."
"$INSTALLED_BIN" steam-hook enable
"$INSTALLED_BIN" ensure
log_success "Steam hook enabled and native Rust bridge daemon active."

# 8. Run diagnostics
echo ""
log_info "Running system doctor check..."
"$INSTALLED_BIN" doctor || true

VERSION_STR="$("$INSTALLED_BIN" --version 2>/dev/null || echo "maclua")"

echo ""
echo -e "${GREEN}${BOLD}==============================================================================${RESET}"
echo -e "${GREEN}${BOLD}      ${VERSION_STR} (100% Rust) Successfully Installed & Upgraded!      ${RESET}"
echo -e "${GREEN}${BOLD}==============================================================================${RESET}"
echo ""
echo -e "Commands:"
echo -e "  ${BOLD}maclua doctor${RESET}             # Verify Steam, appinfo/packageinfo & SQLite DB"
echo -e "  ${BOLD}maclua search <game>${RESET}      # Search Steam games (auto-resolves DLC -> base)"
echo -e "  ${BOLD}maclua status${RESET}             # Check managed games and license health"
echo -e "  ${BOLD}maclua config show${RESET}        # Check Hubcap & Morrenus API keys"
echo -e "  ${BOLD}maclua notproton status${RESET}   # Check Mac hardware, CrossOver & free alternatives"
echo -e "  ${BOLD}maclua steam-hook restart${RESET} # Restart Steam with CEF debugging enabled"
echo ""

if [ -t 0 ]; then
    read -r -p "Would you like to restart Steam now to activate in-client UI? [y/N] " response || response="n"
    response="${response:-n}"
    if [[ "$response" =~ ^[Yy]$ ]]; then
        log_info "Restarting Steam with CEF remote debugging enabled..."
        "$INSTALLED_BIN" steam-hook restart
        log_success "Steam restarted."
    fi
fi
