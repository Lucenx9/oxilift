#!/bin/sh
# Generate a static APT and RPM repository from already prepared packages.
set -eu
site=${1:?pass a new output directory}
key=${2:?pass a signing key fingerprint}
deb=${3:?pass a Debian package}
rpm=${4:?pass a signed RPM package}
shift 4
umask 022
mkdir "$site"
mkdir -p "$site/apt/pool" "$site/rpm"
install -m644 "$deb" "$site/apt/pool/"
install -m644 "$rpm" "$site/rpm/"
gpg --batch --armor --export "$key" > "$site/oxilift-archive-key.asc"
test -s "$site/oxilift-archive-key.asc"

(
    cd "$site/apt"
    apt-ftparchive packages pool > Packages
    gzip -n -k Packages
    apt-ftparchive -o APT::FTPArchive::Release::Origin=Oxilift \
        -o APT::FTPArchive::Release::Label=Oxilift \
        -o APT::FTPArchive::Release::Suite=stable \
        -o APT::FTPArchive::Release::Codename=stable \
        -o APT::FTPArchive::Release::Architectures=amd64 release . > Release
    gpg --batch --local-user "$key" --output InRelease --clearsign Release
    rm Release
)

(
    cd "$site/rpm"
    createrepo_c .
    gpg --batch --local-user "$key" --armor --detach-sign repodata/repomd.xml
)

# Preserve URLs already referenced by clients' cached indexes.
for package do
    case "$package" in
        *.deb) install -m644 "$package" "$site/apt/pool/" ;;
        *.rpm) install -m644 "$package" "$site/rpm/" ;;
        *) exit 1 ;;
    esac
done
