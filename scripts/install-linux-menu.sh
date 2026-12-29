#!/bin/sh
# Install Cinder file-manager integration for the current Linux user.
# Supports Nautilus scripts and KDE Dolphin service menus.
set -eu

GUI_BIN="${1:-cinder-gui}"
if ! command -v "$GUI_BIN" >/dev/null 2>&1 && [ ! -x "$GUI_BIN" ]; then
  echo "Cinder GUI binary not found: $GUI_BIN" >&2
  echo "Usage: $0 [path-to-cinder-gui]" >&2
  exit 1
fi

NAUTILUS_DIR="$HOME/.local/share/nautilus/scripts"
mkdir -p "$NAUTILUS_DIR"

write_nautilus() {
  name="$1"
  flag="$2"
  file="$NAUTILUS_DIR/$name"
  cat > "$file" <<EOF
#!/bin/sh
exec "$GUI_BIN" $flag "\$@"
EOF
  chmod +x "$file"
}

write_nautilus "Cinder - Add to Archive" "--shell-create"
write_nautilus "Cinder - Add to 7z Archive" "--shell-create-7z"
write_nautilus "Cinder - Extract" "--shell-extract"
write_nautilus "Cinder - Extract Here" "--shell-extract-here"
write_nautilus "Cinder - Test Archive" "--shell-test"

KDE_DIR="$HOME/.local/share/kio/servicemenus"
mkdir -p "$KDE_DIR"
cat > "$KDE_DIR/cinder.desktop" <<EOF
[Desktop Entry]
Type=Service
ServiceTypes=KonqPopupMenu/Plugin
MimeType=all/all;
Actions=CinderCreate;CinderExtract;CinderTest;
X-KDE-Priority=TopLevel
Icon=cinder

[Desktop Action CinderCreate]
Name=Add to Cinder archive
Icon=cinder
Exec="$GUI_BIN" --shell-create %F

[Desktop Action CinderExtract]
Name=Extract with Cinder
Icon=cinder
Exec="$GUI_BIN" --shell-extract %F

[Desktop Action CinderTest]
Name=Test archive with Cinder
Icon=cinder
Exec="$GUI_BIN" --shell-test %F
EOF

echo "Installed Cinder Nautilus scripts in $NAUTILUS_DIR"
echo "Installed Cinder Dolphin service menu in $KDE_DIR/cinder.desktop"
echo "Restart the file manager to see the new menu entries."
