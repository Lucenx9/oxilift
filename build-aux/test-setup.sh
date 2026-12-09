#!/bin/sh
# Integration test for setup.sh: install, update, throttling, no downgrade,
# failed downloads and preflights, foreign installs and concurrent updates.
# Uses fake releases served by a curl stand-in; needs no network.
# shellcheck disable=SC2015,SC2016 # `a && b || fail` is intended
set -eu
setup=$(realpath "$(dirname "$0")/../setup.sh")
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
server=$work/server
prefix="$work/native 100% prefix"
root=$prefix/lib/oxilift
mkdir -p "$server" "$work/fakebin"

# curl stand-in: serves $server for the official release URLs only.
cat >"$work/fakebin/curl" <<'EOF'
#!/bin/sh
while [ $# -gt 1 ]; do
    [ "$1" != --output ] || out=$2
    shift
done
case $1 in
    https://github.com/Lucenx9/oxilift/releases/latest/download/*) file=$SERVER/latest/${1##*/} ;;
    https://github.com/Lucenx9/oxilift/releases/download/v*/*) file=$SERVER/${1#*/download/} ;;
    *) echo "unexpected URL $1" >&2; exit 2 ;;
esac
cp "$file" "$out" 2>/dev/null || { echo "404 $1" >&2; exit 22; }
EOF
chmod +x "$work/fakebin/curl"
export PATH="$work/fakebin:$PATH" SERVER="$server"

# release VERSION [REPORTED_VERSION]: builds and publishes a fake release.
release() {
    name=oxilift-$1-x86_64
    dir=$work/build/$name
    mkdir -p "$dir/bin" "$dir/share/metainfo" "$dir/share/icons/hicolor/scalable/apps" "$server/v$1"
    printf '#!/bin/sh\ncase $1 in\n--version) echo "Oxilift %s" ;;\n--desktop-entry-for) printf "[Desktop Entry]\\nExec=%%s %%%%F\\n" "$2" ;;\nesac\n' \
        "${2:-$1}" >"$dir/bin/oxilift"
    chmod +x "$dir/bin/oxilift"
    echo "$1" >"$dir/share/metainfo/io.github.lucenx9.Oxilift.metainfo.xml"
    echo "<svg/>" >"$dir/share/icons/hicolor/scalable/apps/io.github.lucenx9.Oxilift.svg"
    install -Dm755 "$setup" "$dir/libexec/oxilift/setup.sh"
    for reader in dwarfsck dwarfsextract; do
        printf '#!/bin/sh\nexit 0\n' >"$dir/libexec/oxilift/$reader"
        chmod +x "$dir/libexec/oxilift/$reader"
    done
    tar -C "$work/build" -czf "$server/v$1/$name.tar.gz" "$name"
    publish "$1"
}
publish() {
    rm -rf "$server/latest"
    mkdir "$server/latest"
    (cd "$server/v$1" && sha256sum "oxilift-$1-x86_64.tar.gz") >"$server/latest/oxilift-x86_64.sha256"
}
fail() {
    echo "FAIL: $*" >&2
    exit 1
}
active() {
    readlink "$root/current"
}
update() { # runs the bundled helper the way the app does
    rm -f "$root/.last-check"
    "$root/current/libexec/oxilift/setup.sh" --update "$prefix" 2>"$work/stderr"
}
expect_skip() {
    status=0
    output=$("$@") || status=$?
    [ "$status" -eq 75 ] && [ -z "$output" ]
}

echo "first install"
release 0.1.0
"$setup" --prefix "$prefix" 2>/dev/null
[ "$(active)" = releases/0.1.0 ] || fail "current is $(active)"
[ "$("$prefix/bin/oxilift" --version)" = "Oxilift 0.1.0" ] || fail "bin link"
grep -qx "Exec=$prefix/bin/oxilift %F" "$prefix/share/applications/io.github.lucenx9.Oxilift.desktop" || fail "desktop entry"
[ -f "$prefix/share/icons/hicolor/scalable/apps/io.github.lucenx9.Oxilift.svg" ] || fail "icon"
[ ! -L "$prefix/share/applications/io.github.lucenx9.Oxilift.desktop" ] || fail "desktop entry is a link menus may not refresh"

echo "a truncated piped download runs nothing"
cut=$(grep -n 'rm -rf -- "\$root"/\.tmp' "$setup" | cut -d: -f1)
head -n "$cut" "$setup" | sed '$ s|/\.tmp\.\*$||' | sh -s -- --prefix "$prefix" 2>/dev/null || true
[ "$(active)" = releases/0.1.0 ] && [ -x "$root/releases/0.1.0/bin/oxilift" ] || fail "ran a truncated script"
# Cut right after the call's name: dash would run main without its arguments.
sed '$ s|main .*|main|' "$setup" | HOME=$work/home sh -s -- --prefix "$work/cut" 2>/dev/null || true
[ ! -e "$work/cut" ] && [ ! -e "$work/home" ] || fail "ran main from a truncated call"
sh -s -- --prefix "$prefix" <"$setup" 2>/dev/null || fail "piped install"

echo "an old glibc is refused before downloading"
mkdir "$work/oldglibc"
printf '#!/bin/sh\necho "glibc 2.35"\n' >"$work/oldglibc/getconf"
chmod +x "$work/oldglibc/getconf"
if PATH="$work/oldglibc:$PATH" "$setup" --prefix "$work/old" 2>"$work/stderr"; then fail "installed on glibc 2.35"; fi
grep -q 'glibc 2.39 or newer.*has 2.35' "$work/stderr" && [ ! -e "$work/old" ] || fail "old glibc: $(cat "$work/stderr")"
printf '#!/bin/sh\necho "glibc 99broken"\n' >"$work/oldglibc/getconf"
if PATH="$work/oldglibc:$PATH" "$setup" --prefix "$work/old" 2>"$work/stderr"; then fail "installed without glibc"; fi
grep -q 'based on glibc' "$work/stderr" && [ ! -e "$work/old" ] || fail "no glibc: $(cat "$work/stderr")"

echo "repairs a missing launcher"
rm "$prefix/bin/oxilift"
rm "$prefix/share/applications/io.github.lucenx9.Oxilift.desktop"
"$setup" --prefix "$prefix" 2>/dev/null
[ "$("$prefix/bin/oxilift" --version)" = "Oxilift 0.1.0" ] || fail "did not repair launcher"
[ -f "$prefix/share/applications/io.github.lucenx9.Oxilift.desktop" ] || fail "did not repair desktop entry"

echo "repairs the desktop entry after moving an installation"
original="$work/original prefix"
relocated="$work/relocated 100% prefix"
desktop_file=share/applications/io.github.lucenx9.Oxilift.desktop
"$setup" --prefix "$original" 2>/dev/null
mv "$original" "$relocated"
"$setup" --prefix "$relocated" 2>/dev/null
[ "$("$relocated/bin/oxilift" --version)" = "Oxilift 0.1.0" ] || fail "relocated launcher"
grep -Fxq "Exec=$relocated/bin/oxilift %F" "$relocated/$desktop_file" ||
    fail "relocated desktop entry still points to the original prefix"
grep -Fxq "Exec=$relocated/bin/oxilift %F" "$relocated/lib/oxilift/current/$desktop_file" ||
    fail "bundled desktop entry still points to the original prefix"

echo "repairs the desktop entry when a moved release is incomplete"
mv "$relocated" "$original"
rm "$original/lib/oxilift/current/libexec/oxilift/dwarfsck"
"$setup" --prefix "$original" 2>/dev/null
[ -x "$original/lib/oxilift/current/libexec/oxilift/dwarfsck" ] || fail "did not repair moved release"
grep -Fxq "Exec=$original/bin/oxilift %F" "$original/$desktop_file" ||
    fail "repaired desktop entry still points to the previous prefix"
grep -Fxq "Exec=$original/bin/oxilift %F" "$original/lib/oxilift/current/$desktop_file" ||
    fail "repaired release still stores the previous prefix"

echo "repairs a missing active binary and desktop entry"
rm "$root/releases/0.1.0/bin/oxilift" "$root/releases/0.1.0/share/applications/io.github.lucenx9.Oxilift.desktop"
rm "$root/releases/0.1.0/share/icons/hicolor/scalable/apps/io.github.lucenx9.Oxilift.svg"
"$setup" --prefix "$prefix" 2>/dev/null
[ "$("$prefix/bin/oxilift" --version)" = "Oxilift 0.1.0" ] || fail "did not repair binary"
[ -f "$prefix/share/applications/io.github.lucenx9.Oxilift.desktop" ] || fail "did not repair the active release's desktop file"
[ -f "$prefix/share/icons/hicolor/scalable/apps/io.github.lucenx9.Oxilift.svg" ] || fail "did not repair the active release's icon"

echo "repairs a missing desktop entry without reporting an update or replacing the binary"
ln "$root/current/bin/oxilift" "$work/working-binary"
rm "$root/current/share/applications/io.github.lucenx9.Oxilift.desktop"
out=$(update) || fail "could not repair the desktop entry"
[ -z "$out" ] || fail "reported an update for a same-version repair"
[ -f "$prefix/share/applications/io.github.lucenx9.Oxilift.desktop" ] || fail "did not restore the desktop file"
[ "$(stat -c '%d:%i' "$root/current/bin/oxilift")" = "$(stat -c '%d:%i' "$work/working-binary")" ] || fail "replaced a working binary"

echo "repairs missing release assets and their desktop links"
for asset in icons/hicolor/scalable/apps/io.github.lucenx9.Oxilift.svg metainfo/io.github.lucenx9.Oxilift.metainfo.xml; do
    rm "$root/current/share/$asset"
    [ -L "$prefix/share/$asset" ] && [ ! -e "$prefix/share/$asset" ] || fail "expected a broken link for $asset"
    out=$(update) || fail "could not repair $asset"
    [ -z "$out" ] || fail "reported an update for a same-version repair"
    [ -f "$prefix/share/$asset" ] || fail "did not restore $asset"
done
[ "$(stat -c '%d:%i' "$root/current/bin/oxilift")" = "$(stat -c '%d:%i' "$work/working-binary")" ] || fail "replaced a working binary"

echo "repairs a missing update helper in the active release"
rm "$root/current/libexec/oxilift/setup.sh"
"$setup" --prefix "$prefix" 2>/dev/null
[ -x "$root/current/libexec/oxilift/setup.sh" ] || fail "did not restore the update helper"
[ "$(stat -c '%d:%i' "$root/current/bin/oxilift")" = "$(stat -c '%d:%i' "$work/working-binary")" ] || fail "replaced a working binary"

echo "repairs missing or nonexecutable DwarFS readers without reporting an update"
rm "$root/current/libexec/oxilift/dwarfsck"
chmod -x "$root/current/libexec/oxilift/dwarfsextract"
ln "$root/current/$desktop_file" "$work/current-desktop-entry"
out=$(update) || fail "could not repair the DwarFS readers"
[ -z "$out" ] || fail "reported an update for a same-version repair"
[ -x "$root/current/libexec/oxilift/dwarfsck" ] || fail "did not restore dwarfsck"
[ -x "$root/current/libexec/oxilift/dwarfsextract" ] || fail "did not restore dwarfsextract"
[ "$(stat -c '%d:%i' "$root/current/$desktop_file")" = "$(stat -c '%d:%i' "$work/current-desktop-entry")" ] ||
    fail "replaced an unchanged desktop entry while repairing readers"

echo "reinstalls a missing active release"
mv "$root/releases/0.1.0" "$work/lost-release"
"$setup" --prefix "$prefix" 2>/dev/null
[ "$("$prefix/bin/oxilift" --version)" = "Oxilift 0.1.0" ] || fail "did not reinstall release"
[ -f "$prefix/share/applications/io.github.lucenx9.Oxilift.desktop" ] || fail "did not recover desktop entry"

echo "retries an interrupted first install"
interrupted=$work/interrupted
mkdir -p "$interrupted/bin"
ln -s ../lib/oxilift/current/bin/oxilift "$interrupted/bin/oxilift"
env -u HOME "$setup" --prefix "$interrupted" 2>/dev/null
[ "$("$interrupted/bin/oxilift" --version)" = "Oxilift 0.1.0" ] || fail "did not recover install"

echo "no update available"
[ -z "$(update)" ] || fail "reported an update"

echo "update is throttled after a recent check"
release 0.2.0
expect_skip "$root/current/libexec/oxilift/setup.sh" --update "$prefix" || fail "not throttled"

echo "manual update bypasses the recent check"
[ "$("$root/current/libexec/oxilift/setup.sh" --update-now "$prefix")" = 0.2.0 ] || fail "update did not report 0.2.0"
[ "$(active)" = releases/0.2.0 ] && [ -d "$root/releases/0.1.0" ] || fail "switch or previous release"
[ "$(cat "$prefix/share/metainfo/io.github.lucenx9.Oxilift.metainfo.xml")" = 0.2.0 ] || fail "metainfo"

echo "no downgrade"
publish 0.1.0
[ -z "$(update)" ] && [ "$(active)" = releases/0.2.0 ] || fail "downgraded"

echo "failed release check can be retried"
rm "$server/latest/oxilift-x86_64.sha256"
if update >/dev/null; then fail "reported success for a failed check"; fi
[ ! -e "$root/.last-check" ] || fail "throttled after failed release check"

echo "malformed checksum metadata keeps the active release"
release 0.3.0
printf '%s\n' 'invalid checksum' >>"$server/latest/oxilift-x86_64.sha256"
if update >/dev/null; then fail "accepted invalid checksum metadata"; fi
[ "$(active)" = releases/0.2.0 ] || fail "switched after invalid metadata"

echo "corrupt download keeps the active release"
release 0.3.0
echo tampered >"$work/build/oxilift-0.3.0-x86_64/bin/extra"
tar -C "$work/build" -czf "$server/v0.3.0/oxilift-0.3.0-x86_64.tar.gz" oxilift-0.3.0-x86_64
if out=$(update); then fail "accepted a corrupt archive"; fi
[ -z "$out" ] && [ -s "$work/stderr" ] || fail "error reporting"
[ "$(active)" = releases/0.2.0 ] && ! [ -e "$root/releases/0.3.0" ] || fail "corrupt release activated"

echo "missing archive keeps the active release"
rm "$server/v0.3.0/oxilift-0.3.0-x86_64.tar.gz"
if update >/dev/null; then fail "accepted a missing archive"; fi
[ "$(active)" = releases/0.2.0 ] || fail "switched without archive"

echo "preflight failure keeps the active release"
release 0.4.0 9.9.9
if update >/dev/null; then fail "accepted a broken binary"; fi
[ "$(active)" = releases/0.2.0 ] && ! [ -e "$root/releases/0.4.0" ] || fail "broken release activated"

echo "a binary that cannot start names its runtime requirements"
release 0.4.0
name=oxilift-0.4.0-x86_64
printf '#!/bin/sh\nexit 127\n' >"$work/build/$name/bin/oxilift"
tar -C "$work/build" -czf "$server/v0.4.0/$name.tar.gz" "$name"
publish 0.4.0
if update >/dev/null; then fail "accepted a binary that cannot start"; fi
grep -q 'GTK 4.14 and libadwaita 1.5' "$work/stderr" || fail "no runtime requirements in: $(cat "$work/stderr")"
[ "$(active)" = releases/0.2.0 ] && [ ! -e "$root/releases/0.4.0" ] || fail "unstartable release activated"

echo "an incomplete archive keeps the active release"
release 0.4.0
name=oxilift-0.4.0-x86_64
rm "$work/build/$name/libexec/oxilift/setup.sh"
tar -C "$work/build" -czf "$server/v0.4.0/$name.tar.gz" "$name"
publish 0.4.0
if update >/dev/null; then fail "accepted an archive without an update helper"; fi
[ "$(active)" = releases/0.2.0 ] && [ ! -e "$root/releases/0.4.0" ] || fail "incomplete release activated"

echo "an archive missing desktop assets keeps the active release"
release 0.4.0
rm "$work/build/$name/share/metainfo/io.github.lucenx9.Oxilift.metainfo.xml"
tar -C "$work/build" -czf "$server/v0.4.0/$name.tar.gz" "$name"
publish 0.4.0
if update >/dev/null; then fail "accepted an archive without metainfo"; fi
[ "$(active)" = releases/0.2.0 ] && [ ! -e "$root/releases/0.4.0" ] || fail "release without metainfo activated"

echo "concurrent update is skipped"
release 0.5.0
flock "$root/.lock" sleep 2 &
sleep 0.5
expect_skip update && [ "$(active)" = releases/0.2.0 ] || fail "ran while locked"
expect_skip "$root/current/libexec/oxilift/setup.sh" --update-now "$prefix" || fail "manual check ignored lock"
wait

echo "update prunes old releases"
[ "$(update)" = 0.5.0 ] || fail "update to 0.5.0"
[ -d "$root/releases/0.2.0" ] && ! [ -e "$root/releases/0.1.0" ] || fail "pruning"
[ -z "$(find "$root" -name '.tmp.*')" ] || fail "temporary files left behind"

echo "a release still running is kept"
cp /bin/sleep "$root/releases/0.2.0/bin/sleep"
"$root/releases/0.2.0/bin/sleep" 30 &
running=$!
release 0.6.0
[ "$(update)" = 0.6.0 ] && [ -d "$root/releases/0.2.0" ] || fail "pruned a running release"
kill "$running"
wait "$running" 2>/dev/null || true
release 0.7.0
[ "$(update)" = 0.7.0 ] && ! [ -e "$root/releases/0.2.0" ] || fail "kept an unused release"

echo "installation only switches after desktop integration succeeds"
release 0.8.0
name=oxilift-0.8.0-x86_64
echo '<svg/>' >"$work/build/$name/share/icons/future.svg"
tar -C "$work/build" -czf "$server/v0.8.0/$name.tar.gz" "$name"
publish 0.8.0
icon=$prefix/share/icons/future.svg
mkdir "$icon"
if update >/dev/null; then fail "accepted an integration failure"; fi
[ "$(active)" = releases/0.7.0 ] || fail "switched before completing integration"
[ ! -e "$root/.last-check" ] || fail "throttled after failed integration"
rmdir "$icon"
[ "$(update)" = 0.8.0 ] && [ -f "$icon" ] || fail "could not retry"
rm "$icon"
[ -z "$(update)" ] && [ -f "$icon" ] || fail "did not repair the active release's icon"

echo "a directory in place of the desktop entry stops an update before it switches"
entry=$prefix/share/applications/io.github.lucenx9.Oxilift.desktop
rm "$entry" && mkdir "$entry"
release 0.8.1
if update >/dev/null; then fail "accepted a directory as the desktop entry"; fi
[ "$(active)" = releases/0.8.0 ] || fail "switched with a directory as the desktop entry"
[ -z "$(find "$prefix/share/applications" -name '.oxilift-entry.*')" ] || fail "left a staged desktop entry"
rmdir "$entry"
[ "$(update)" = 0.8.1 ] && [ -f "$entry" ] || fail "could not retry after the desktop entry was fixed"

echo "reports runtime requirements for an unstartable active release newer than upstream"
binary=$root/releases/0.8.1/bin/oxilift
printf '#!/bin/sh\nexit 127\n' >"$binary"
publish 0.8.0
if "$setup" --prefix "$prefix" 2>"$work/stderr"; then fail "reported a broken binary as up to date"; fi
grep -q 'Oxilift 0.8.1 could not start.*GTK 4.14 and libadwaita 1.5' "$work/stderr" ||
    fail "no runtime requirements in: $(cat "$work/stderr")"
[ "$(active)" = releases/0.8.1 ] || fail "downgraded an unstartable active release"

echo "repairs an active binary that cannot start"
publish 0.8.1
"$setup" --prefix "$prefix" 2>"$work/stderr" || fail "could not repair the active binary: $(cat "$work/stderr")"
[ "$("$prefix/bin/oxilift" --version)" = "Oxilift 0.8.1" ] || fail "active binary still cannot start"

echo "an active binary reporting the wrong version is repaired"
ln "$root/current/libexec/oxilift/setup.sh" "$work/working-update-helper"
printf '#!/bin/sh\ncase $1 in\n--version) echo "Oxilift 9.9.9" ;;\n--desktop-entry-for) printf "[Desktop Entry]\\nExec=%%s %%%%F\\n" "$2" ;;\nesac\n' >"$binary"
"$setup" --prefix "$prefix" 2>"$work/stderr"
[ "$("$prefix/bin/oxilift" --version)" = "Oxilift 0.8.1" ] || fail "kept a binary reporting the wrong version"
[ "$(stat -c '%d:%i' "$root/current/libexec/oxilift/setup.sh")" = "$(stat -c '%d:%i' "$work/working-update-helper")" ] ||
    fail "replaced a valid update helper"

echo "a wrong-version binary is repaired with an incomplete release"
printf '#!/bin/sh\ncase $1 in\n--version) echo "Oxilift 9.9.9" ;;\n--desktop-entry-for) printf "[Desktop Entry]\\nExec=%%s %%%%F\\n" "$2" ;;\nesac\n' >"$binary"
rm "$root/current/libexec/oxilift/dwarfsck"
"$setup" --prefix "$prefix" 2>"$work/stderr"
[ "$("$prefix/bin/oxilift" --version)" = "Oxilift 0.8.1" ] || fail "kept a wrong-version binary during repair"
[ -x "$root/current/libexec/oxilift/dwarfsck" ] || fail "did not restore dwarfsck during repair"

echo "foreign installation is left alone"
other=$work/other
mkdir -p "$other/bin"
echo original >"$other/bin/oxilift"
if "$setup" --prefix "$other" 2>/dev/null; then fail "took over a foreign install"; fi
[ "$(cat "$other/bin/oxilift")" = original ] && ! [ -e "$other/lib" ] || fail "touched a foreign install"
if "$setup" --update "$work/none" 2>/dev/null; then fail "updated a missing install"; fi

echo "honors XDG_DATA_HOME for the default prefix"
home=$work/home
data=$work/data
HOME=$home XDG_DATA_HOME=$data "$setup" 2>/dev/null
release 0.9.0
rm -f "$home/.local/lib/oxilift/.last-check"
[ "$(HOME=$home XDG_DATA_HOME=$data "$home/.local/lib/oxilift/current/libexec/oxilift/setup.sh" --update "$home/.local")" = 0.9.0 ] ||
    fail "update with XDG_DATA_HOME"
grep -qx "Exec=$home/.local/bin/oxilift %F" "$data/applications/io.github.lucenx9.Oxilift.desktop" || fail "desktop entry in XDG_DATA_HOME"
[ "$(cat "$data/metainfo/io.github.lucenx9.Oxilift.metainfo.xml")" = 0.9.0 ] || fail "metainfo in XDG_DATA_HOME"
[ ! -e "$home/.local/share" ] || fail "integrated outside XDG_DATA_HOME"

echo "setup.sh tests passed"
