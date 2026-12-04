#!/bin/sh
# Builds dist/Oxilift-<version>-x86_64.AppImage (and its .zsync) with
# linuxdeploy and its GTK plugin. Build on the oldest distro you support:
# the AppImage needs that glibc or newer (CI uses Ubuntu 24.04).
set -eu
umask 022   # the AppImage is run by other users
cd "$(dirname "$0")/.."
root=$PWD
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
id=io.github.lucenx9.Oxilift
tools=$root/target/appimage-tools
appdir=$root/target/AppDir

mkdir -p "$tools" dist
fetch() { [ -x "$tools/$1" ] || { curl -fsSL -o "$tools/$1" "$2" && chmod +x "$tools/$1"; }; }
fetch linuxdeploy https://github.com/linuxdeploy/linuxdeploy/releases/download/continuous/linuxdeploy-x86_64.AppImage
fetch linuxdeploy-plugin-gtk.sh https://raw.githubusercontent.com/linuxdeploy/linuxdeploy-plugin-gtk/master/linuxdeploy-plugin-gtk.sh

cargo build --release -p oxilift-gtk
rm -rf "$appdir"
build-aux/install.sh "$appdir/usr"

export PATH="$tools:$PATH"
export APPIMAGE_EXTRACT_AND_RUN=1   # no FUSE needed for the build tools
export DEPLOY_GTK_VERSION=4
export LINUXDEPLOY_OUTPUT_VERSION="$version"
export LDAI_OUTPUT="dist/Oxilift-$version-x86_64.AppImage"
export LDAI_UPDATE_INFORMATION="gh-releases-zsync|Lucenx9|oxilift|latest|Oxilift-*x86_64.AppImage.zsync"
linuxdeploy --appdir "$appdir" --plugin gtk \
    --desktop-file "$appdir/usr/share/applications/$id.desktop" \
    --icon-file "$appdir/usr/share/icons/hicolor/256x256/apps/$id.png"
# The plugin's launch hook forces X11 (no Wayland-only sessions) and an
# Adwaita GTK_THEME (libadwaita does light and dark itself): drop both.
sed -i '/^export GDK_BACKEND=/d; /^export GTK_THEME=/d' "$appdir/apprun-hooks/linuxdeploy-plugin-gtk.sh"
zsync=$(basename "$LDAI_OUTPUT").zsync
rm -f "$LDAI_OUTPUT" "dist/$zsync" "$zsync"   # no stale sidecar passes the check below
linuxdeploy --appdir "$appdir" --output appimage
[ ! -f "$zsync" ] || mv -f "$zsync" dist/
[ -f "dist/$zsync" ] || { echo "missing dist/$zsync" >&2; exit 1; }
ls -l dist
