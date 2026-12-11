#!/bin/sh
# Package the same native payload as the release archive.
set -eu
format=${1:?pass deb or rpm}
archive=$(realpath "${2:?pass a release archive}")
output=$(realpath -m "${3:?pass an output directory}")
version=${4:?pass the package version}
printf '%s\n' "$version" | grep -Eqx '[0-9]+\.[0-9]+\.[0-9]+'
spec=$(realpath "$(dirname "$0")/oxilift.spec")
umask 022
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
mkdir -p "$output" "$work/root/usr"
tar -xzf "$archive" -C "$work/root/usr" --strip-components=1
rm "$work/root/usr/libexec/oxilift/setup.sh"
cd "$work"

case "$format" in
    deb)
        mkdir -p debian root/DEBIAN root/usr/share/doc
        mv root/usr/share/licenses/oxilift root/usr/share/doc/oxilift
        mv root/usr/share/doc/oxilift/LICENSE root/usr/share/doc/oxilift/copyright
        rmdir root/usr/share/licenses
        cat > debian/control <<'EOF'
Source: oxilift
Section: utils
Priority: optional
Maintainer: Oxilift contributors <185146821+Lucenx9@users.noreply.github.com>
Homepage: https://github.com/Lucenx9/oxilift

Package: oxilift
Architecture: amd64
Depends: ${shlibs:Depends}, libgtk-4-1 (>= 4.14), libadwaita-1-0 (>= 1.5),
 desktop-file-utils, shared-mime-info
Description: Native Linux AppImage manager
 Install, integrate, update and remove AppImages without a background daemon.
EOF
        printf 'oxilift (%s) stable; urgency=medium\n\n  * Upstream release.\n\n -- Oxilift contributors <185146821+Lucenx9@users.noreply.github.com>  %s\n' \
            "$version" "$(date -Ru -d "@${SOURCE_DATE_EPOCH:-0}")" > debian/changelog
        dpkg-shlibdeps -Tdebian/substvars root/usr/bin/oxilift
        dpkg-gencontrol -P"root"
        dpkg-deb --root-owner-group --build root "$output/oxilift_${version}_amd64.deb"
        ;;
    rpm)
        rpmbuild -bb --define "_topdir $work" --define "oxilift_stage $work/root/usr" \
            --define "oxilift_version $version" "$spec"
        mv "$work/RPMS/x86_64/oxilift-$version-1.x86_64.rpm" "$output"
        ;;
    *)
        echo "unknown package format: $format" >&2
        exit 1
        ;;
esac
