#!/bin/sh
# Builds the native x86_64 release into dist/:
#   oxilift-X.Y.Z-x86_64.tar.gz   the bundle setup.sh installs
#   oxilift-x86_64.sha256         one sha256sum line naming that archive
#   setup.sh                      the installer, also bundled in the archive
# Build on the oldest distro you support (CI uses Ubuntu 24.04).
set -eu
umask 022
cd "$(dirname "$0")/.."
[ "$(uname -m)" = x86_64 ] || { echo "release bundles are x86_64 only" >&2; exit 1; }
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
name=oxilift-$version-x86_64
stage=target/release-stage
bundle=$stage/$name

rm -rf "$stage"
rm -f dist/oxilift-*-x86_64.tar.gz dist/oxilift-x86_64.sha256 dist/setup.sh
build-aux/install.sh "$bundle" --appdir
rm -f "$bundle/share/applications/mimeinfo.cache"
install -Dm755 setup.sh "$bundle/libexec/oxilift/setup.sh"
install -Dm644 LICENSE "$bundle/share/licenses/oxilift/LICENSE"
build-aux/third-party-licenses.py "$bundle/share/licenses/oxilift/crates"
need=$(objdump -T "$bundle/bin/oxilift" | grep -o 'GLIBC_[0-9.]*' | cut -d_ -f2 | sort -Vu | tail -n 1)
[ -n "$need" ] || { echo "could not read the glibc versions the binary needs; is objdump installed?" >&2; exit 1; }
floor=$(sed -n 's/^ *glibc_floor=\([0-9.]*\).*/\1/p' setup.sh)
[ "$(printf '%s\n%s\n' "$need" "$floor" | sort -V | tail -n 1)" = "$floor" ] ||
    { echo "the binary needs glibc $need; raise glibc_floor in setup.sh" >&2; exit 1; }
reported=$("$bundle/bin/oxilift" --version)
[ "$reported" = "Oxilift $version" ] || { echo "unexpected --version: $reported" >&2; exit 1; }

mkdir -p dist
tar --sort=name --owner=0 --group=0 --numeric-owner \
    --mtime="@${SOURCE_DATE_EPOCH:-$(git log -1 --format=%ct)}" \
    -C "$stage" -czf "dist/$name.tar.gz" "$name"
(cd dist && sha256sum "$name.tar.gz" >oxilift-x86_64.sha256)
install -m755 setup.sh dist/setup.sh
ls -l dist
