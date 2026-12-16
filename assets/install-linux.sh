#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN_DIR="$HOME/.local/bin"
APP_DIR="$HOME/.local/share/applications"
ICON_DIR="$HOME/.local/share/icons/hicolor/scalable/apps"

mkdir -p "$BIN_DIR" "$APP_DIR" "$ICON_DIR"

cp "$SCRIPT_DIR/radimcmd-tui" "$BIN_DIR/radimcmd-tui"
cp "$SCRIPT_DIR/radimcmd-gui" "$BIN_DIR/radimcmd-gui"
chmod +x "$BIN_DIR/radimcmd-tui" "$BIN_DIR/radimcmd-gui"

cp "$SCRIPT_DIR/radimcmd.svg" "$ICON_DIR/radimcmd.svg"

cat <<EOF > "$APP_DIR/radimcmd-gui.desktop"
[Desktop Entry]
Type=Application
Name=radimcmd
GenericName=Dual-Pane File Manager
Comment=Lightweight dual-pane file manager inspired by Norton Commander and Total Commander
Exec=$BIN_DIR/radimcmd-gui
Icon=$ICON_DIR/radimcmd.svg
Terminal=false
Categories=System;FileTools;FileManager;
StartupWMClass=radimcmd
EOF

command -v update-desktop-database >/dev/null && update-desktop-database "$APP_DIR" || true
command -v kbuildsycoca6 >/dev/null && kbuildsycoca6 >/dev/null 2>&1 || true

echo "Installed radimcmd & radimcmd-gui to $BIN_DIR and desktop launcher to $APP_DIR"
