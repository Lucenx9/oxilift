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
build-aux/install-data.sh "$prefix" "$share"
desktop="$share/applications/$id.desktop"
if [ "$mode" != "--appdir" ]; then
    entry=$("$prefix/bin/oxilift" --desktop-entry-for "$prefix/bin/oxilift")
    printf '%s\n' "$entry" > "$desktop"
fi
# So the system finds Oxilift for AppImage files right away.
if command -v update-desktop-database >/dev/null; then
    update-desktop-database -q "$share/applications" || true
fi
