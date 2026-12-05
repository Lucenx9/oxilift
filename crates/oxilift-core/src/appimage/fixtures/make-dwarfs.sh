#!/bin/sh
# Regenerate the test payload with mkdwarfs 0.15.10.
set -eu
dest=$(dirname "$0")/desktop.dwarfs
root=$(mktemp -d)
trap 'rm -rf -- "$root"' EXIT
mkdir -p "$root/share/applications" "$root/share/metainfo" "$root/share/icons" "$root/resources"
cat > "$root/share/applications/Tool[1].desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=Example Tool
Terminal=true
Exec=tool --open %U
Icon=tool
Categories=Utility;
MimeType=text/plain;
DESKTOP
cat > "$root/share/metainfo/tool.metainfo.xml" <<'META'
<component><id>org.example.Tool</id><releases><release version="1.4.0"/></releases></component>
META
ln -s 'share/applications' "$root/apps"
ln -s 'apps/Tool[1].desktop' "$root/org.example.Tool.desktop"
ln -s '/share/icons/tool.svg' "$root/.DirIcon"
echo '<svg xmlns="http://www.w3.org/2000/svg"/>' > "$root/share/icons/tool.svg"
touch "$root/resources/app-update.yml"
printf '\177ELF\000GLIBC_2.31\000' > "$root/AppRun"
mkdwarfs -i "$root" -o "$dest" --force --no-create-timestamp --no-history \
    --set-time 0 --set-owner 0 --set-group 0 --order path -l1 --no-progress

# A data block unrelated to inspection. Tests damage its contents to check that
# listing and filename fallbacks do not decompress it.
fallback=$(mktemp -d)
trap 'rm -rf -- "$root" "$fallback"' EXIT
echo 'Unrelated application data' > "$fallback/data"
mkdwarfs -i "$fallback" -o "$(dirname "$dest")/fallback.dwarfs" --force \
    --no-create-timestamp --no-history --set-time 0 --set-owner 0 --set-group 0 -l1 --no-progress
