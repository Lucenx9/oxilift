#!/bin/sh
# Install the two static, read-only DwarFS tools into a private directory.
set -eu
dest=${1:?pass an installation directory}
version=0.15.10
arch=$(uname -m)
case "$arch" in
    x86_64) digest=cf90c6fca3b0a069bf5f0a2b66ca613ed78f53f0a9d1bc4a73c08330492cd4b3 ;;
    aarch64) digest=ad41e474be69825dced9ceea2bac8bf480a00821cd5bb801a740f000dc130812 ;;
    armv7*) arch=arm; digest=4d296701212c210008519dac83ebd6825ffe80cef231d3bdd7afa7b78ee4f72b ;;
    i?86) arch=i386; digest=6a8e2e78d6a27d8884784c7f2918f1a7f6f4bd89a9002e4e0e33d86e028b293b ;;
    loongarch64) digest=5c91cdcef253cc1b580a5d5c7b8d26ad6fbc950d2e9ba294726460ea0640f0d2 ;;
    ppc64) digest=f2ad3def562d8d2dd0749be9155468cc617e19e03a0aa21e6929735f49f4a887 ;;
    ppc64le) digest=ba38a4e490cb82d66ac6703e0964136312d5ab16e621fc886a17d24ab405144c ;;
    riscv64) digest=699d86ee030809edf3b02f33d3de01440948dce0dc11589ebc53b4ecddca110b ;;
    s390x) digest=3339f4dcce39d6b9fc5b84a29866bfc5e6843e138251dffd1817cda64e351000 ;;
    *) echo "Use your distribution's dwarfsck and dwarfsextract for $arch" >&2; exit 0 ;;
esac
release=dwarfs-$version-Linux-$arch
cache=$(dirname "$0")/../target/dwarfs-tools
mkdir -p "$cache"
tmp=$(mktemp -d "$cache/.install.XXXXXX")
trap 'rm -rf -- "$tmp"' EXIT
archive=$cache/$release.tar.xz
verify() {
    printf '%s  %s\n' "$digest" "$1" | sha256sum --check --status
}
if ! [ -f "$archive" ] || ! verify "$archive"; then
    curl -fsSL "https://github.com/mhx/dwarfs/releases/download/v$version/$release.tar.xz" -o "$tmp/download"
    verify "$tmp/download"
    mv -f "$tmp/download" "$archive"
fi
tar -xJf "$archive" -C "$tmp" "$release/bin/dwarfsck" "$release/bin/dwarfsextract"
for tool in dwarfsck dwarfsextract; do
    install -Dm755 "$tmp/$release/bin/$tool" "$dest/$tool"
done
install -Dm644 "$(dirname "$0")/dwarfs-LICENSE" "$dest/dwarfs-LICENSE"
