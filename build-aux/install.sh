#!/bin/sh
# Installs a release build under a prefix:
#   build-aux/install.sh [prefix]        (default ~/.local)
# Builds first if target/release/oxilift is missing.
set -eu
cd "$(dirname "$0")/.."
prefix=${1:-$HOME/.local}
id=io.github.lucenx9.Oxilift
data=crates/oxilift-gtk/data

[ -x target/release/oxilift ] || cargo build --release -p oxilift-gtk

install -Dm755 target/release/oxilift "$prefix/bin/oxilift"
install -Dm644 "$data/$id.desktop" "$prefix/share/applications/$id.desktop"
install -Dm644 "$data/$id.metainfo.xml" "$prefix/share/metainfo/$id.metainfo.xml"
(cd "$data/icons" && find . -type f) | while read -r f; do
    install -Dm644 "$data/icons/$f" "$prefix/share/icons/$f"
done
install -Dm644 assets/icons/oxilift.svg "$prefix/share/icons/hicolor/scalable/apps/$id.svg"
for lang in $(cat po/LINGUAS); do
    mkdir -p "$prefix/share/locale/$lang/LC_MESSAGES"
    msgfmt -o "$prefix/share/locale/$lang/LC_MESSAGES/oxilift.mo" "po/$lang.po"
done
# So the system finds Oxilift for AppImage files right away.
if command -v update-desktop-database >/dev/null; then
    update-desktop-database -q "$prefix/share/applications" || true
fi
