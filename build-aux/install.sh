#!/bin/sh
# Installs a release build under a prefix:
#   build-aux/install.sh [prefix] [--system-dwarfs]  (default ~/.local)
# Builds the native binary before installing.
set -eu
cd "$(dirname "$0")/.."
prefix=${1:-$HOME/.local}
mode=${2:-}
prefix=$(realpath -m -- "$prefix")
share=$prefix/share
if [ "$mode" != "--appdir" ] && [ -n "${HOME:-}" ] && [ "$prefix" = "$(realpath -m -- "$HOME/.local")" ]; then
    case ${XDG_DATA_HOME:-} in /*) share=$(realpath -m -- "$XDG_DATA_HOME") ;; esac
fi
id=io.github.lucenx9.Oxilift
data=crates/oxilift-gtk/data

artifacts=$(mktemp)
trap 'rm -f -- "$artifacts"' EXIT
cargo build --release --locked -p oxilift-gtk --message-format=json-render-diagnostics > "$artifacts"
binary=$(python3 - "$artifacts" <<'PY'
import json
import sys

with open(sys.argv[1], encoding="utf-8") as messages:
    for line in messages:
        message = json.loads(line)
        if message.get("executable") and message["target"]["name"] == "oxilift":
            print(message["executable"])
            break
    else:
        sys.exit("Cargo did not report the Oxilift executable")
PY
)

if [ "$mode" != "--system-dwarfs" ]; then
    build-aux/dwarfs-readers.sh "$prefix/libexec/oxilift"
fi
install -Dm755 "$binary" "$prefix/bin/oxilift"
desktop="$share/applications/$id.desktop"
if [ "$mode" = "--appdir" ]; then
    install -Dm644 "$data/$id.desktop" "$desktop"
else
    entry=$("$prefix/bin/oxilift" --desktop-entry-for "$prefix/bin/oxilift")
    mkdir -p "$share/applications"
    printf '%s\n' "$entry" > "$desktop"
fi
install -Dm644 "$data/$id.metainfo.xml" "$share/metainfo/$id.metainfo.xml"
(cd "$data/icons" && find . -type f) | while read -r f; do
    install -Dm644 "$data/icons/$f" "$share/icons/$f"
done
install -Dm644 assets/icons/oxilift.svg "$share/icons/hicolor/scalable/apps/$id.svg"
for lang in $(cat po/LINGUAS); do
    mkdir -p "$prefix/share/locale/$lang/LC_MESSAGES"
    msgfmt -o "$prefix/share/locale/$lang/LC_MESSAGES/oxilift.mo" "po/$lang.po"
done
# So the system finds Oxilift for AppImage files right away.
if command -v update-desktop-database >/dev/null; then
    update-desktop-database -q "$share/applications" || true
fi
