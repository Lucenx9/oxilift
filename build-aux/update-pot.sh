#!/bin/sh
# Regenerates po/oxilift.pot from the UI sources.
# xgettext (< 0.24) has no Rust mode; the C lexer works once lifetimes
# ('a, 'static, '_) are blanked, keeping line numbers for the references.
set -eu
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
grep -rlE 'gettext\(|fill\(|plural\(|n_\(' crates/oxilift-gtk/src | sort > po/POTFILES
while read -r f; do
    mkdir -p "$tmp/$(dirname "$f")"
    sed -E "s/'(static|[a-z_])([^a-zA-Z0-9_'])/ \1\2/g" "$f" > "$tmp/$f"
done < po/POTFILES
(cd "$tmp" && xgettext --language=C --from-code=UTF-8 \
    --keyword=gettext --keyword=n_ --keyword=pgettext:1c,2 --keyword=fill:1 --keyword=plural:1,2 --keyword=ngettext:1,2 \
    --add-comments=TRANSLATORS --package-name=oxilift \
    --msgid-bugs-address=https://github.com/Lucenx9/oxilift/issues \
    -f "$OLDPWD/po/POTFILES" -o "$OLDPWD/po/oxilift.pot")
