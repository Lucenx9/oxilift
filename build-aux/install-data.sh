#!/bin/sh
# Install the files shared by source installations and the Nix package.
set -eu
prefix=${1:?pass an installation prefix}
share=${2:?pass a desktop data directory}
id=io.github.lucenx9.Oxilift
data=crates/oxilift-gtk/data

install -Dm644 "$data/$id.desktop" "$share/applications/$id.desktop"
install -Dm644 "$data/$id.metainfo.xml" "$share/metainfo/$id.metainfo.xml"
(cd "$data/icons" && find . -type f) | while read -r file; do
    install -Dm644 "$data/icons/$file" "$share/icons/$file"
done
while IFS= read -r lang; do
    mkdir -p "$prefix/share/locale/$lang/LC_MESSAGES"
    msgfmt -o "$prefix/share/locale/$lang/LC_MESSAGES/oxilift.mo" "po/$lang.po"
done < po/LINGUAS
