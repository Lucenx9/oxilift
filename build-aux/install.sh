#!/bin/sh
# Installs a release build under a prefix:
#   build-aux/install.sh [prefix]        (default ~/.local)
# Builds the native binary before installing.
set -eu
cd "$(dirname "$0")/.."
prefix=${1:-$HOME/.local}
mode=${2:-}
prefix=$(realpath -m -- "$prefix")
id=io.github.lucenx9.Oxilift
data=crates/oxilift-gtk/data

target_dir=$(realpath -m -- "${CARGO_TARGET_DIR:-${CARGO_BUILD_TARGET_DIR:-target}}")
cargo build --release --locked -p oxilift-gtk --target-dir "$target_dir"
binary=$target_dir/release/oxilift

install -Dm755 "$binary" "$prefix/bin/oxilift"
desktop="$prefix/share/applications/$id.desktop"
if [ "$mode" = "--appdir" ]; then
    install -Dm644 "$data/$id.desktop" "$desktop"
else
    entry=$("$prefix/bin/oxilift" --desktop-entry-for "$prefix/bin/oxilift")
    mkdir -p "$prefix/share/applications"
    printf '%s\n' "$entry" > "$desktop"
fi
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
