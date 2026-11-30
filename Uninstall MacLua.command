#!/bin/bash
# Double-click launcher for MacLua uninstallation on macOS.
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
cd "$SCRIPT_DIR"
bash "$SCRIPT_DIR/uninstall.sh"
echo ""
read -r -p "Press Enter to close this window..." _
