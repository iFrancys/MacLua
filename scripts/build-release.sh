#!/bin/bash
# ==============================================================================
# MacLua Release Packager for GitHub Releases (Universal macOS arm64 + x86_64)
# ==============================================================================
# Produces ready-to-upload GitHub Release assets in ./dist/:
#   - MacLua-v<ver>-macOS-Installer.dmg        (Graphical 1-click Install/Uninstall apps)
#   - MacLua-v<ver>-macOS-Installer.zip        (Zipped Install/Uninstall apps)
#   - MacLua-macOS-universal.tar.gz            (Standalone universal CLI + scripts)
#   - MacLua-v<ver>-source-installable.zip     (Complete clean installable source code)
#   - MacLua-v<ver>-source-installable.tar.gz  (Complete clean installable source tarball)
#   - SHA256SUMS.txt                           (Verification checksums for all assets)
# ==============================================================================

set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CARGO_TOML="$ROOT_DIR/rust/Cargo.toml"
VERSION="$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$CARGO_TOML" | head -n 1)"
if [ -z "$VERSION" ]; then
    echo "Failed to read version from $CARGO_TOML" >&2
    exit 1
fi
TAG="v${VERSION}"
DIST_DIR="$ROOT_DIR/dist"
STAGE_DIR="$(mktemp -d "${TMPDIR:-/tmp}/maclua-release.XXXXXX")"

cleanup() {
    rm -rf "$STAGE_DIR"
}
trap cleanup EXIT

echo "[Release] Packaging MacLua ${TAG}..."

mkdir -p "$DIST_DIR"
rm -f "$DIST_DIR"/MacLua-* "$DIST_DIR"/SHA256SUMS.txt

# 1. Build universal binary (arm64 + x86_64) when both targets are installed, else host arch
INSTALLED_TARGETS="$(rustup target list --installed 2>/dev/null || true)"
HAS_ARM64=0
HAS_X64=0
echo "$INSTALLED_TARGETS" | grep -q '^aarch64-apple-darwin$' && HAS_ARM64=1 || true
echo "$INSTALLED_TARGETS" | grep -q '^x86_64-apple-darwin$' && HAS_X64=1 || true

UNIVERSAL_BIN="$STAGE_DIR/maclua"
if [ "$HAS_ARM64" -eq 1 ] && [ "$HAS_X64" -eq 1 ]; then
    echo "[Release] Building arm64 release binary..."
    cargo build --manifest-path "$CARGO_TOML" --release --target aarch64-apple-darwin
    echo "[Release] Building x86_64 release binary..."
    cargo build --manifest-path "$CARGO_TOML" --release --target x86_64-apple-darwin
    /usr/bin/lipo -create \
        "$ROOT_DIR/rust/target/aarch64-apple-darwin/release/maclua" \
        "$ROOT_DIR/rust/target/x86_64-apple-darwin/release/maclua" \
        -output "$UNIVERSAL_BIN"
    echo "[Release] Created universal macOS binary (arm64 + x86_64)."
else
    echo "[Release] Building host architecture release binary..."
    cargo build --manifest-path "$CARGO_TOML" --release
    cp "$ROOT_DIR/rust/target/release/maclua" "$UNIVERSAL_BIN"
fi

chmod 755 "$UNIVERSAL_BIN"
/usr/bin/codesign --force --sign - -- "$UNIVERSAL_BIN" 2>/dev/null || true
/usr/bin/lipo -info "$UNIVERSAL_BIN" || true

# 2. Generate macOS AppIcon.icns from assets/maclua_icon.png
ICON_ICNS="$STAGE_DIR/AppIcon.icns"
ICONSET_DIR="$STAGE_DIR/AppIcon.iconset"
mkdir -p "$ICONSET_DIR"
if [ -f "$ROOT_DIR/assets/maclua_icon.png" ] && command -v sips &>/dev/null && command -v iconutil &>/dev/null; then
    for sz in 16 32 64 128 256 512; do
        /usr/bin/sips -z "$sz" "$sz" "$ROOT_DIR/assets/maclua_icon.png" --out "$ICONSET_DIR/icon_${sz}x${sz}.png" >/dev/null 2>&1 || true
        sz2=$((sz * 2))
        /usr/bin/sips -z "$sz2" "$sz2" "$ROOT_DIR/assets/maclua_icon.png" --out "$ICONSET_DIR/icon_${sz}x${sz}@2x.png" >/dev/null 2>&1 || true
    done
    /usr/bin/iconutil -c icns "$ICONSET_DIR" -o "$ICON_ICNS" 2>/dev/null || true
fi

# 3. Build Install MacLua.app (1-click graphical macOS installer, zero Terminal/Rust needed)
INSTALL_APP="$STAGE_DIR/dmg/Install MacLua.app"
mkdir -p "$INSTALL_APP/Contents/MacOS" "$INSTALL_APP/Contents/Resources"
cp "$UNIVERSAL_BIN" "$INSTALL_APP/Contents/Resources/maclua"
cp "$ROOT_DIR/install.sh" "$INSTALL_APP/Contents/Resources/install.sh"
chmod 755 "$INSTALL_APP/Contents/Resources/maclua" "$INSTALL_APP/Contents/Resources/install.sh"
[ -f "$ICON_ICNS" ] && cp "$ICON_ICNS" "$INSTALL_APP/Contents/Resources/AppIcon.icns"

cat > "$INSTALL_APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key>
    <string>Install MacLua</string>
    <key>CFBundleDisplayName</key>
    <string>Install MacLua</string>
    <key>CFBundleIdentifier</key>
    <string>dev.maclua.installer</string>
    <key>CFBundleVersion</key>
    <string>${VERSION}</string>
    <key>CFBundleShortVersionString</key>
    <string>${VERSION}</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleExecutable</key>
    <string>install-maclua-gui</string>
    <key>CFBundleIconFile</key>
    <string>AppIcon</string>
    <key>LSMinimumSystemVersion</key>
    <string>12.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
EOF

cat > "$INSTALL_APP/Contents/MacOS/install-maclua-gui" <<'EOF'
#!/bin/bash
set -euo pipefail

APP_DIR="$(cd "$(dirname "$0")/.." && pwd)"
RES_DIR="$APP_DIR/Resources"
BIN_PATH="$RES_DIR/maclua"
INSTALLER_SH="$RES_DIR/install.sh"
LOG_FILE="${TMPDIR:-/tmp}/maclua-installer.log"

if ! /usr/bin/osascript -e 'display dialog "Install or upgrade MacLua (100% Native Rust) on this Mac?\n\nMacLua will:\n• Install the native maclua binary in Application Support\n• Link the maclua CLI command in ~/.local/bin\n• Enable Steam in-client UI & background LaunchAgent\n• Preserve all your existing settings, keys, and games" with title "MacLua Installer" buttons {"Cancel", "Install MacLua"} default button "Install MacLua"' >/dev/null 2>&1; then
    exit 0
fi

if MACLUA_PREBUILT_BIN="$BIN_PATH" /bin/bash "$INSTALLER_SH" < /dev/null > "$LOG_FILE" 2>&1; then
    RESTART_BTN="$(/usr/bin/osascript -e 'button returned of (display dialog "MacLua has been installed and configured automatically!\n\nRestart Steam now to activate the MacLua icon next to the Store Cart?" with title "MacLua Installed ✓" buttons {"Later", "Restart Steam Now"} default button "Restart Steam Now")' 2>/dev/null || echo "Later")"
    if [ "$RESTART_BTN" = "Restart Steam Now" ]; then
        "$HOME/Library/Application Support/MacLua/bin/maclua" steam-hook restart >/dev/null 2>&1 || true
    fi
else
    ERR_TAIL="$(tail -n 12 "$LOG_FILE" | tr '"' "'" | tr '\n' ' ')"
    /usr/bin/osascript -e "display alert \"MacLua Installation Failed\" message \"$ERR_TAIL\" as critical" >/dev/null 2>&1 || true
    exit 1
fi
EOF
chmod 755 "$INSTALL_APP/Contents/MacOS/install-maclua-gui"
/usr/bin/codesign --force --deep --sign - -- "$INSTALL_APP" 2>/dev/null || true

# 4. Build Uninstall MacLua.app (1-click graphical macOS uninstaller)
UNINSTALL_APP="$STAGE_DIR/dmg/Uninstall MacLua.app"
mkdir -p "$UNINSTALL_APP/Contents/MacOS" "$UNINSTALL_APP/Contents/Resources"
cp "$ROOT_DIR/uninstall.sh" "$UNINSTALL_APP/Contents/Resources/uninstall.sh"
chmod 755 "$UNINSTALL_APP/Contents/Resources/uninstall.sh"
[ -f "$ICON_ICNS" ] && cp "$ICON_ICNS" "$UNINSTALL_APP/Contents/Resources/AppIcon.icns"

cat > "$UNINSTALL_APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key>
    <string>Uninstall MacLua</string>
    <key>CFBundleDisplayName</key>
    <string>Uninstall MacLua</string>
    <key>CFBundleIdentifier</key>
    <string>dev.maclua.uninstaller</string>
    <key>CFBundleVersion</key>
    <string>${VERSION}</string>
    <key>CFBundleShortVersionString</key>
    <string>${VERSION}</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleExecutable</key>
    <string>uninstall-maclua-gui</string>
    <key>CFBundleIconFile</key>
    <string>AppIcon</string>
    <key>LSMinimumSystemVersion</key>
    <string>12.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
EOF

cat > "$UNINSTALL_APP/Contents/MacOS/uninstall-maclua-gui" <<'EOF'
#!/bin/bash
set -euo pipefail

APP_DIR="$(cd "$(dirname "$0")/.." && pwd)"
UNINSTALL_SH="$APP_DIR/Resources/uninstall.sh"

if ! /usr/bin/osascript -e 'display dialog "Uninstall MacLua and restore Steam to vanilla state?\n\nYour personal settings and snapshots in ~/Library/Application Support/MacLua are preserved unless you delete them manually." with title "Uninstall MacLua" buttons {"Cancel", "Uninstall"} default button "Cancel"' >/dev/null 2>&1; then
    exit 0
fi

if /bin/bash "$UNINSTALL_SH" < /dev/null >/dev/null 2>&1; then
    /usr/bin/osascript -e 'display dialog "MacLua has been cleanly uninstalled and Steam has been restored to vanilla state." with title "MacLua Uninstalled ✓" buttons {"OK"} default button "OK"' >/dev/null 2>&1 || true
else
    /usr/bin/osascript -e 'display alert "Uninstall encountered an error" message "Run ./uninstall.sh from Terminal for details." as critical' >/dev/null 2>&1 || true
    exit 1
fi
EOF
chmod 755 "$UNINSTALL_APP/Contents/MacOS/uninstall-maclua-gui"
/usr/bin/codesign --force --deep --sign - -- "$UNINSTALL_APP" 2>/dev/null || true

# 5. Add Quick Start README.txt inside the DMG
cat > "$STAGE_DIR/dmg/README.txt" <<EOF
MacLua ${TAG} — 100% Native Rust Steam Manager for macOS (Apple Silicon & Intel)
===============================================================================

QUICK INSTALL (NO TERMINAL OR RUST REQUIRED):
1. Double-click "Install MacLua.app".
   (If macOS Gatekeeper warns about an unsigned developer, right-click
    "Install MacLua.app" -> Open, or run:
    curl -fsSL https://raw.githubusercontent.com/iFrancys/MacLua/main/install.sh | bash)
2. Click "Install MacLua", then "Restart Steam Now".
3. Open Steam -> Store -> click the MacLua icon next to the Cart button!

UNINSTALL:
Double-click "Uninstall MacLua.app" at any time to cleanly remove MacLua
and restore Steam to vanilla state.

PROJECT & CHANGELOG:
https://github.com/iFrancys/MacLua
EOF

# 6. Create DMG & Installer ZIP
DMG_OUT="$DIST_DIR/MacLua-${TAG}-macOS-Installer.dmg"
/usr/bin/hdiutil create \
    -volname "MacLua ${TAG}" \
    -srcfolder "$STAGE_DIR/dmg" \
    -ov -format UDZO \
    "$DMG_OUT" >/dev/null
echo "[Release] Created $DMG_OUT"

INST_ZIP="$DIST_DIR/MacLua-${TAG}-macOS-Installer.zip"
/usr/bin/ditto -c -k --sequesterRsrc --keepParent "$STAGE_DIR/dmg" "$INST_ZIP"
# Rebuild clean flat zip with Install/Uninstall apps directly at top level
rm -f "$INST_ZIP"
(cd "$STAGE_DIR/dmg" && /usr/bin/ditto -c -k --sequesterRsrc . "$INST_ZIP")
echo "[Release] Created $INST_ZIP"

# 7. Create standalone universal binary archive (used by 1-line curl | bash installer)
BIN_STAGE="$STAGE_DIR/binpkg"
mkdir -p "$BIN_STAGE"
cp "$UNIVERSAL_BIN" "$BIN_STAGE/maclua"
cp "$ROOT_DIR/install.sh" "$BIN_STAGE/install.sh"
cp "$ROOT_DIR/uninstall.sh" "$BIN_STAGE/uninstall.sh"
cp "$ROOT_DIR/LICENSE" "$BIN_STAGE/LICENSE"
cp "$ROOT_DIR/README.md" "$BIN_STAGE/README.md"
[ -f "$ROOT_DIR/CHANGELOG.md" ] && cp "$ROOT_DIR/CHANGELOG.md" "$BIN_STAGE/CHANGELOG.md"
chmod 755 "$BIN_STAGE/maclua" "$BIN_STAGE/install.sh" "$BIN_STAGE/uninstall.sh"

UNI_TAR="$DIST_DIR/MacLua-macOS-universal.tar.gz"
tar -czf "$UNI_TAR" -C "$BIN_STAGE" .
echo "[Release] Created $UNI_TAR"

# 8. Create complete, clean, installable source code archives (.zip & .tar.gz)
SRC_STAGE="$STAGE_DIR/MacLua-${TAG}"
mkdir -p "$SRC_STAGE"
rsync -a \
    --exclude='.git' \
    --exclude='dist' \
    --exclude='rust/target' \
    --exclude='rust/fuzz/target' \
    --exclude='rust/fuzz/artifacts' \
    --exclude='rust/fuzz/corpus' \
    --exclude='.DS_Store' \
    --exclude='.superpowers' \
    --exclude='*.log' \
    "$ROOT_DIR/" "$SRC_STAGE/"
chmod 755 "$SRC_STAGE/install.sh" "$SRC_STAGE/uninstall.sh" "$SRC_STAGE/Install MacLua.command" "$SRC_STAGE/Uninstall MacLua.command" "$SRC_STAGE/scripts/build-release.sh" 2>/dev/null || true

SRC_ZIP="$DIST_DIR/MacLua-${TAG}-source-installable.zip"
SRC_TAR="$DIST_DIR/MacLua-${TAG}-source-installable.tar.gz"
(cd "$STAGE_DIR" && /usr/bin/ditto -c -k --sequesterRsrc "MacLua-${TAG}" "$SRC_ZIP")
tar -czf "$SRC_TAR" -C "$STAGE_DIR" "MacLua-${TAG}"
echo "[Release] Created $SRC_ZIP"
echo "[Release] Created $SRC_TAR"

# 9. Generate SHA-256 checksums
(
    cd "$DIST_DIR"
    shasum -a 256 \
        "MacLua-${TAG}-macOS-Installer.dmg" \
        "MacLua-${TAG}-macOS-Installer.zip" \
        "MacLua-macOS-universal.tar.gz" \
        "MacLua-${TAG}-source-installable.zip" \
        "MacLua-${TAG}-source-installable.tar.gz" > SHA256SUMS.txt
)
echo "[Release] Created $DIST_DIR/SHA256SUMS.txt"
ls -lh "$DIST_DIR"
