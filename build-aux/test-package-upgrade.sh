#!/bin/sh
# Run as root inside a disposable Ubuntu, Debian, or Fedora container.
set -eu
format=${1:?pass deb or rpm}
version=${2:?pass the candidate version}
key=/packages/oxilift-archive-key.asc

case "$format" in
    deb)
        export DEBIAN_FRONTEND=noninteractive
        apt-get update -qq
        apt-get install -y --no-install-recommends dbus-daemon libglib2.0-bin xauth xdotool xvfb
        # Minimal container images can exclude locales during installation.
        dpkg-deb --contents "/packages/apt/pool/oxilift_${version}_amd64.deb" |
            grep -F './usr/share/locale/it/LC_MESSAGES/oxilift.mo'
        apt-get install -y --no-install-recommends /packages/apt/pool/oxilift_0.0.0_amd64.deb
        test "$(dpkg-query -W -f='${Version}' oxilift)" = 0.0.0
        install -m644 "$key" /usr/share/keyrings/oxilift.asc
        printf '%s\n' 'deb [signed-by=/usr/share/keyrings/oxilift.asc] file:/packages/apt ./' \
            > /etc/apt/sources.list.d/oxilift.list
        ;;
    rpm)
        dnf -y --setopt=install_weak_deps=False install \
            dbus-daemon diffutils glib2 xorg-x11-server-Xvfb xorg-x11-xauth xdotool
        rpmkeys --import "$key"
        dnf -y --setopt=install_weak_deps=False install /packages/rpm/oxilift-0.0.0-1.x86_64.rpm
        test "$(rpm -q --qf '%{VERSION}' oxilift)" = 0.0.0
        cat > /etc/yum.repos.d/oxilift.repo <<'EOF'
[oxilift]
name=Oxilift
baseurl=file:///packages/rpm
gpgkey=file:///packages/oxilift-archive-key.asc
gpgcheck=1
repo_gpgcheck=1
EOF
        ;;
    *)
        exit 1
        ;;
esac

export HOME
HOME=$(mktemp -d)
trap 'rm -rf -- "$HOME"' EXIT
export XDG_CONFIG_HOME="$HOME/config" XDG_DATA_HOME="$HOME/data"
export XDG_CACHE_HOME="$HOME/cache" XDG_STATE_HOME="$HOME/state" XDG_RUNTIME_DIR="$HOME/runtime"
mkdir -p "$XDG_CONFIG_HOME/oxilift" "$XDG_DATA_HOME/oxilift"
install -d -m700 "$XDG_RUNTIME_DIR"
touch "$HOME/Upgrade fixture.AppImage"
chmod +x "$HOME/Upgrade fixture.AppImage"
cat > "$HOME/library.json" <<EOF
[
  {
    "id": "upgrade-fixture", "name": "Oxilift upgrade fixture",
    "path": "$HOME/Upgrade fixture.AppImage", "version": "1.0", "kind": "Type2",
    "arch": "X86_64", "size": 0, "sha256": "", "categories": [], "mime_types": [],
    "self_updating": false, "signature": {"signed": false, "has_key": false},
    "settings": {}, "versions": [], "installed_at": 0
  }
]
EOF
printf '[updates]\ncheck = "never"\nskip_metered = false\n' > "$HOME/config.toml"
cp "$HOME/library.json" "$XDG_DATA_HOME/oxilift/"
cp "$HOME/config.toml" "$XDG_CONFIG_HOME/oxilift/"

case "$format" in
    deb)
        apt-get update -qq
        apt-get install -y --only-upgrade oxilift
        test "$(dpkg-query -W -f='${Version}' oxilift)" = "$version"
        ;;
    rpm)
        dnf -y upgrade oxilift
        test "$(rpm -q --qf '%{VERSION}' oxilift)" = "$version"
        ;;
esac
cmp "$HOME/library.json" "$XDG_DATA_HOME/oxilift/library.json"
cmp "$HOME/config.toml" "$XDG_CONFIG_HOME/oxilift/config.toml"
test "$(oxilift --version)" = "Oxilift $version"
oxilift list --json | grep -F '"name":"Oxilift upgrade fixture"'
oxilift check --scheduled
test ! -e "$XDG_DATA_HOME/oxilift/scheduled-check.json"
test -x /usr/libexec/oxilift/dwarfsck
test -x /usr/libexec/oxilift/dwarfsextract
gio mime application/vnd.appimage | grep -F 'io.github.lucenx9.Oxilift.desktop'
# Xvfb has no GPU device.
GTK_A11Y=none GSK_RENDERER=cairo timeout 20s xvfb-run -a dbus-run-session -- sh -ec '
    gio launch /usr/share/applications/io.github.lucenx9.Oxilift.desktop
    xdotool search --sync --onlyvisible --class "^io[.]github[.]lucenx9[.]Oxilift$"
'
