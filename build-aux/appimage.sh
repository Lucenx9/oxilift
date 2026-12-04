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
verified() {
    printf '%s  %s\n' "$2" "$1" | sha256sum --check --status
}

fetch() {
    path=$tools/$1
    if [ -f "$path" ] && verified "$path" "$3"; then
        chmod +x "$path"
        return
    fi
    tmp=$(mktemp "$tools/$1.XXXXXX")
    trap 'rm -f "$tmp"' EXIT
    curl -fsSL -o "$tmp" "$2"
    verified "$tmp" "$3" || { echo "checksum mismatch for $1" >&2; exit 1; }
    chmod +x "$tmp"
    mv -f "$tmp" "$path"
    trap - EXIT
}

fetch linuxdeploy \
    https://github.com/linuxdeploy/linuxdeploy/releases/download/1-alpha-20251107-1/linuxdeploy-x86_64.AppImage \
    c20cd71e3a4e3b80c3483cef793cda3f4e990aca14014d23c544ca3ce1270b4d
fetch linuxdeploy-plugin-gtk.sh \
    https://raw.githubusercontent.com/linuxdeploy/linuxdeploy-plugin-gtk/7a3fbc31a9e5075073ff8790f26effbac5f84453/linuxdeploy-plugin-gtk.sh \
    b0f4cbc684a0103a9651f0955b635eaea0096b3a66c0f5a2c2aa337960375171
fetch runtime-x86_64 \
    https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64 \
    2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d

cargo build --release --locked -p oxilift-gtk
rm -rf "$appdir"
build-aux/install.sh "$appdir/usr" --appdir

export PATH="$tools:$PATH"
export APPIMAGE_EXTRACT_AND_RUN=1   # no FUSE needed for the build tools
export DEPLOY_GTK_VERSION=4
export LINUXDEPLOY_OUTPUT_VERSION="$version"
export LDAI_RUNTIME_FILE="$tools/runtime-x86_64"
export LDAI_OUTPUT="dist/Oxilift-$version-x86_64.AppImage"
export LDAI_UPDATE_INFORMATION="gh-releases-zsync|Lucenx9|oxilift|latest|Oxilift-*x86_64.AppImage.zsync"
linuxdeploy --appdir "$appdir" --plugin gtk \
    --desktop-file "$appdir/usr/share/applications/$id.desktop" \
    --icon-file "$appdir/usr/share/icons/hicolor/256x256/apps/$id.png"
# The plugin's launch hook forces X11 (no Wayland-only sessions) and an
# Adwaita GTK_THEME (libadwaita does light and dark itself). Preserve the
# full XDG fallback when the host does not explicitly set data directories.
sed -i \
    -e '/^export GDK_BACKEND=/d; /^export GTK_THEME=/d' \
    -e 's|^export XDG_DATA_DIRS=.*|export XDG_DATA_DIRS="$APPDIR/usr/share:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"|' \
    "$appdir/apprun-hooks/linuxdeploy-plugin-gtk.sh"
zsync=$(basename "$LDAI_OUTPUT").zsync
rm -f "$LDAI_OUTPUT" "dist/$zsync" "$zsync"   # no stale sidecar passes the check below
linuxdeploy --appdir "$appdir" --output appimage
[ ! -f "$zsync" ] || mv -f "$zsync" dist/
[ -f "dist/$zsync" ] || { echo "missing dist/$zsync" >&2; exit 1; }
ls -l dist
