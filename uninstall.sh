#!/bin/bash
# ==============================================================================
# MacLua - Clean Uninstaller for macOS (100% Native Rust)
# ==============================================================================
# Disables Steam CEF hook, unloads LaunchAgents, removes installed binary and
# CLI symlinks, and restores Steam to vanilla state.
# ==============================================================================

set -euo pipefail

INSTALLED_BIN="$HOME/Library/Application Support/MacLua/bin/maclua"

BOLD="\033[1m"
GREEN="\033[32m"
YELLOW="\033[33m"
RESET="\033[0m"

echo -e "${YELLOW}${BOLD}[MacLua] Uninstalling MacLua...${RESET}"

# 1. Disable Steam Hook and remove LaunchAgents
if [ -x "$INSTALLED_BIN" ]; then
    "$INSTALLED_BIN" steam-hook disable || true
    "$INSTALLED_BIN" agent remove || true
fi

for PLIST in \
    "$HOME/Library/LaunchAgents/dev.maclua.bridge.plist" \
    "$HOME/Library/LaunchAgents/com.maclua.ensure.plist"; do
    if [ -f "$PLIST" ]; then
        /bin/launchctl unload "$PLIST" 2>/dev/null || true
        rm -f "$PLIST"
    fi
done

# 2. Remove CLI symlinks and standalone binary
rm -f "$HOME/.local/bin/maclua"
if [ -w "/usr/local/bin" ]; then
    rm -f "/usr/local/bin/maclua" 2>/dev/null || true
fi
rm -f "$INSTALLED_BIN"

echo -e "${GREEN}${BOLD}[MacLua] ✓ MacLua successfully uninstalled.${RESET}"
echo "Steam has been restored to vanilla state."
echo "Note: Your personal settings/vault remain in ~/Library/Application Support/MacLua (remove manually if desired)."
