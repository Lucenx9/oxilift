#!/bin/sh
# Installs or updates the Oxilift binary release (x86_64) for one user.
#
#   setup.sh [--prefix DIR]    install or update; DIR defaults to ~/.local
#   setup.sh --update PREFIX   used by the app: prints the new version on
#                              stdout after switching, nothing when up to
#                              date, 75 if checked recently or busy. Errors
#                              go to stderr with a nonzero exit status.
#
#   setup.sh --update-now PREFIX   same update, even after a recent check.
#
# Layout under the prefix:
#   lib/oxilift/releases/X.Y.Z/  one extracted release each
#   lib/oxilift/current          -> releases/X.Y.Z, switched atomically
#   bin/oxilift                  -> ../lib/oxilift/current/bin/oxilift
#   share/applications, share/icons, share/metainfo: desktop integration
# shellcheck disable=SC2015 # `test && test || die` is intended
set -eu
umask 022

# Everything runs from main, so `curl … | sh` only starts once the whole
# script has arrived: a cut-off download cannot run a partial command.
main() {
    repo=https://github.com/Lucenx9/oxilift
    id=io.github.lucenx9.Oxilift
    arch=x86_64
    glibc_floor=2.39 # build-aux/release.sh checks the binary against this
    check_minutes=60 # Share a check across repeated launches within an hour.

    mode=install
    quiet=
    manual=
    prefix=

    die() {
        printf 'Oxilift setup: %s\n' "$*" >&2
        exit 1
    }
    say() {
        [ -n "$quiet" ] || printf '%s\n' "$*" >&2
    }

    while [ $# -gt 0 ]; do
        case $1 in
            --prefix | --update | --update-now)
                [ $# -ge 2 ] || die "$1 needs a directory"
                [ -n "$2" ] || die "$1 needs a directory"
                [ "$1" = --prefix ] || { mode=update; quiet=1; }
                [ "$1" != --update-now ] || manual=1
                prefix=$2
                shift 2
                ;;
            *) die "unknown argument: $1 (use --prefix DIR or --update PREFIX)" ;;
        esac
    done
    [ -n "$prefix" ] || prefix=${HOME:?}/.local
    case $prefix in
        /*) ;;
        *) [ "$mode" = install ] || die "--update needs an absolute prefix" ;;
    esac
    [ "$(uname -s)" = Linux ] && [ "$(uname -m)" = "$arch" ] ||
        die "releases are built for Linux $arch only; build Oxilift from source"
    glibc=$(getconf GNU_LIBC_VERSION 2>/dev/null) || glibc=
    printf '%s\n' "$glibc" | grep -Eqx 'glibc [0-9]+\.[0-9]+(\.[0-9]+)?' ||
        die "releases need a distribution based on glibc; build Oxilift from source"
    glibc=${glibc#glibc }
    [ "$(printf '%s\n%s\n' "$glibc_floor" "$glibc" | sort -V | head -n 1)" = "$glibc_floor" ] ||
        die "releases need glibc $glibc_floor or newer, as in Ubuntu 24.04 or Debian 13, but this system has $glibc; build Oxilift from source"
    for tool in curl flock realpath sha256sum tar; do
        command -v "$tool" >/dev/null || die "$tool is required"
    done

    prefix=$(realpath -m -- "$prefix")
    root=$prefix/lib/oxilift
    link=$prefix/bin/oxilift
    link_target=../lib/oxilift/current/bin/oxilift
    share=$prefix/share
    # Menus look in the user's data directory, which XDG_DATA_HOME can move.
    if [ -n "${HOME:-}" ] && [ "$prefix" = "$(realpath -m -- "$HOME/.local")" ]; then
        case ${XDG_DATA_HOME:-} in /*) share=$(realpath -m -- "$XDG_DATA_HOME") ;; esac
    fi
    desktop_file=applications/$id.desktop
    # Restore the launcher binary last so the helpers are ready when it can run.
    release_executables='libexec/oxilift/setup.sh libexec/oxilift/dwarfsck libexec/oxilift/dwarfsextract bin/oxilift'

    # Never take over a build-aux/install.sh or packaged installation.
    if [ -e "$link" ] || [ -L "$link" ]; then
        [ "$(readlink -- "$link")" = "$link_target" ] ||
            die "$link belongs to another Oxilift installation; remove it first"
    elif [ "$mode" = update ]; then
        die "Oxilift was not installed in $prefix by setup.sh"
    fi

    mkdir -p "$root/releases" || die "cannot write to $prefix"
    exec 9>>"$root/.lock"
    if [ "$mode" = update ]; then
        flock -n 9 || exit 75 # another update is already running
        [ -n "$manual" ] || [ -z "$(find "$root/.last-check" -mmin "-$check_minutes" 2>/dev/null)" ] || exit 75
    else
        flock 9
    fi

    current=
    if [ -L "$root/current" ]; then
        target=$(readlink -- "$root/current")
        printf '%s\n' "$target" | grep -Eqx 'releases/[0-9]+\.[0-9]+\.[0-9]+' ||
            die "unexpected current release link in $root"
        current=${target#releases/}
    elif [ "$mode" = update ] || [ -e "$root/current" ]; then
        die "no managed release is active in $root"
    fi

    ensure_launcher() {
        if [ "$(readlink -- "$link" 2>/dev/null)" = "$link_target" ]; then
            return
        fi
        mkdir -p "$prefix/bin"
        ln -sT -- "$link_target" "$link"
    }

    # Holding the lock: any temporary directory left behind is stale.
    rm -rf -- "$root"/.tmp.*
    tmp=$(mktemp -d "$root/.tmp.XXXXXX")
    staged=
    trap 'rm -rf -- "$tmp" ${staged:+"$staged"}' EXIT
    trap 'exit 1' HUP INT TERM

    ensure_integration() {
        (cd "$1/share" && find icons metainfo -type f) >"$tmp/integration"
        while IFS= read -r file; do
            target=$root/current/share/$file
            path=$share/$file
            [ "$(readlink -- "$path" 2>/dev/null)" != "$target" ] || continue
            mkdir -p "$(dirname "$path")"
            ln -sfnT -- "$target" "$path"
        done <"$tmp/integration"
    }

    write_desktop_entry() { # release version
        "$1/bin/oxilift" --desktop-entry-for "$link" >"$tmp/desktop-entry" ||
            die "Oxilift $2 could not describe its desktop entry"
        store_desktop_entry "$tmp/desktop-entry" "$1"
    }

    store_desktop_entry() { # generated file, release
        # Refresh the stored entry too, so older bundled helpers can reuse it.
        if [ ! -f "$2/share/$desktop_file" ] ||
            [ "$(cat -- "$2/share/$desktop_file")" != "$(cat -- "$1")" ]; then
            mkdir -p "$2/share/applications"
            mv -fT -- "$1" "$2/share/$desktop_file"
        fi
    }

    # A regular file that appears after `current` switches: menus that watch
    # the folder skip a link created before its target exists, and see no
    # event when only the target changes. It is staged before the switch, so
    # a folder that cannot take it fails the run while the old release is
    # still active.
    stage_desktop_entry() { # release
        source=$1/share/$desktop_file
        path=$share/$desktop_file
        [ ! -d "$path" ] || [ -L "$path" ] || return 1
        [ -L "$path" ] || [ "$(cat -- "$path" 2>/dev/null)" != "$(cat -- "$source")" ] || return 0
        mkdir -p "$share/applications" &&
            staged=$(mktemp "$share/applications/.oxilift-entry.XXXXXX") &&
            cp -- "$source" "$staged" &&
            chmod 644 -- "$staged"
    }

    publish_desktop_entry() {
        [ -z "$staged" ] || mv -fT -- "$staged" "$share/$desktop_file"
        staged=
    }

    # Starts the binary once, offering to install missing libraries.
    preflight() { # binary version
        "$1" --version >/dev/null 2>&1 ||
            { install_runtime "$1" && "$1" --version >/dev/null; } ||
            die "Oxilift $2 could not start. It needs GTK 4.14 and libadwaita 1.5 or newer$(runtime_hint)"
    }

    refresh_menus() {
        if command -v update-desktop-database >/dev/null; then
            update-desktop-database -q "$share/applications" || true
        fi
        # GTK rescans icons when the theme folder changes. Same rule as the app
        # (D10): refresh only a cache that a theme index allows.
        touch -c -- "$share/icons/hicolor" || true
        if [ -f "$share/icons/hicolor/index.theme" ] && command -v gtk-update-icon-cache >/dev/null; then
            gtk-update-icon-cache -q -f "$share/icons/hicolor" || true
        fi
    }

    distribution() {
        # shellcheck source=/dev/null
        echo " $(. /etc/os-release 2>/dev/null && echo "${ID:-} ${ID_LIKE:-}") "
    }

    runtime_packages() { # the package manager command that installs GTK and libadwaita
        command=$(case $(distribution) in
            *" arch "*) echo "pacman -S --needed --noconfirm gtk4 libadwaita" ;;
            *" fedora "*) echo "dnf install -y gtk4 libadwaita" ;;
            *" suse "*) echo "zypper --non-interactive install libgtk-4-1 libadwaita-1-0" ;;
            *" debian "* | *" ubuntu "*) echo "apt-get install -y libgtk-4-1 libadwaita-1-0" ;;
        esac)
        # Atomic variants such as Fedora Silverblue have no dnf.
        [ -z "$command" ] || ! command -v "${command%% *}" >/dev/null || echo "$command"
    }

    runtime_hint() {
        case $(distribution) in *" nixos "*)
            echo ". On NixOS, enable programs.nix-ld or build Oxilift from source"
            return
            ;;
        esac
        packages=$(runtime_packages)
        [ -z "$packages" ] || echo ". Install them with: sudo $packages"
    }

    # Offers to install missing libraries with the package manager. Asks on the
    # terminal, which also works under `curl | sh`, and never during updates.
    install_runtime() { # binary
        [ "$mode" = install ] && ldd "$1" 2>/dev/null | grep -q 'not found' || return 1
        packages=$(runtime_packages)
        [ -n "$packages" ] && (exec </dev/tty >/dev/tty) 2>/dev/null || return 1
        sudo=
        if [ "$(id -u)" -ne 0 ]; then
            command -v sudo >/dev/null || return 1
            sudo="sudo "
        fi
        refresh= # fresh APT systems have no package lists yet
        case $packages in apt-get*) refresh="${sudo}apt-get update" ;; esac
        printf 'Oxilift needs GTK 4 and libadwaita. Install them now with "%s%s"? [Y/n] ' \
            "${refresh:+$refresh && }" "$sudo$packages" >/dev/tty
        read -r answer </dev/tty || return 1
        case $answer in "" | [Yy] | [Yy][Ee][Ss]) ;; *) return 1 ;; esac
        # shellcheck disable=SC2086 # the commands are split into words on purpose
        { [ -z "$refresh" ] || $refresh; } </dev/tty && $sudo$packages </dev/tty
    }

    is_executable() {
        [ -f "$1" ] && [ -x "$1" ]
    }

    release_has_executables() {
        for executable in $release_executables; do
            is_executable "$1/$executable" || return 1
        done
    }

    release_has_desktop_assets() {
        [ -f "$1/share/icons/hicolor/scalable/apps/$id.svg" ] &&
            [ -f "$1/share/metainfo/$id.metainfo.xml" ]
    }

    fetch() { # url max-bytes output
        curl --disable --proto '=https' --proto-redir '=https' --tlsv1.2 --fail --silent \
            --show-error --location --retry 2 --connect-timeout 20 --max-time 900 \
            --max-filesize "$2" --output "$3" "$1" || die "could not download $1"
    }

    sums=oxilift-$arch.sha256
    fetch "$repo/releases/latest/download/$sums" 4096 "$tmp/$sums"
    [ "$(wc -l <"$tmp/$sums")" -eq 1 ] &&
        grep -Eqx "[0-9a-f]{64}  oxilift-[0-9]+\.[0-9]+\.[0-9]+-$arch\.tar\.gz" "$tmp/$sums" ||
        die "unexpected contents in $sums"
    archive=$(cut -d' ' -f3 "$tmp/$sums")
    version=${archive#oxilift-}
    version=${version%-"$arch".tar.gz}

    if [ -n "$current" ] &&
        [ "$(printf '%s\n%s\n' "$version" "$current" | sort -V | tail -n 1)" = "$current" ]; then
        if release_has_executables "$root/current" && release_has_desktop_assets "$root/current" &&
            [ -f "$root/current/share/$desktop_file" ]; then
            # Only the published version can be restored from a download.
            [ "$version" = "$current" ] || preflight "$root/current/bin/oxilift" "$current"
            if reported=$("$root/current/bin/oxilift" --version 2>/dev/null) &&
                [ "$reported" = "Oxilift $current" ]; then
                ensure_launcher
                ensure_integration "$root/current"
                write_desktop_entry "$root/current" "$current"
                stage_desktop_entry "$root/current" || die "the Oxilift desktop entry could not be installed"
                publish_desktop_entry
                refresh_menus
                touch "$root/.last-check"
                say "Oxilift $current is up to date"
                exit 0
            fi
        fi
        [ "$version" = "$current" ] || die "the active Oxilift $current installation is incomplete"
    fi

    say "Downloading Oxilift $version…"
    fetch "$repo/releases/download/v$version/$archive" 268435456 "$tmp/$archive"
    (cd "$tmp" && sha256sum --check --status --strict "$sums") ||
        die "$archive does not match its published checksum"

    top=oxilift-$version-$arch
    top_re=$(printf '%s' "$top" | sed 's/\./\\./g')
    listing=$(tar -tzf "$tmp/$archive") || die "cannot read $archive"
    if printf '%s\n' "$listing" | grep -Evq "^$top_re(/|\$)" ||
        printf '%s\n' "$listing" | grep -Eq '(^|/)\.\.(/|$)'; then
        die "$archive contains unexpected paths"
    fi
    tar -xzf "$tmp/$archive" -C "$tmp" --no-same-owner || die "cannot extract $archive"
    new=$tmp/$top
    release_has_executables "$new" || die "$archive is missing required executables"
    release_has_desktop_assets "$new" || die "$archive is missing required desktop assets"

    # Preflight the new binary before anything visible changes.
    preflight "$new/bin/oxilift" "$version"
    reported=$("$new/bin/oxilift" --version)
    [ "$reported" = "Oxilift $version" ] || die "expected Oxilift $version, got $reported"
    write_desktop_entry "$new" "$version"

    # Point icons, metainfo and the launcher at the stable path before making
    # the new version visible. Existing links keep resolving to the active release.
    ensure_integration "$new"
    ensure_launcher
    destination=$root/releases/$version
    if [ "$version" = "$current" ] && [ -d "$destination" ]; then
        # Restore the missing desktop files before making a repaired executable visible.
        store_desktop_entry "$new/share/$desktop_file" "$destination"
        while IFS= read -r file; do
            path=$destination/share/$file
            [ -f "$path" ] || install -Dm644 -- "$new/share/$file" "$path"
        done <"$tmp/integration"
        for executable in $release_executables; do
            path=$destination/$executable
            if [ "$executable" = bin/oxilift ] && is_executable "$path"; then
                reported=$("$path" --version 2>/dev/null) || reported=
                [ "$reported" != "Oxilift $version" ] || continue
            else
                is_executable "$path" && continue
            fi
            mkdir -p "$(dirname "$path")"
            mv -fT -- "$new/$executable" "$path"
        done
    else
        rm -rf -- "${destination:?}"
        mv -T -- "$new" "$destination"
    fi
    stage_desktop_entry "$destination" || die "the Oxilift desktop entry could not be installed"
    ln -s "releases/$version" "$tmp/current"
    mv -T -- "$tmp/current" "$root/current"
    publish_desktop_entry
    refresh_menus
    touch "$root/.last-check"

    if [ "$mode" = install ]; then
        say "Installed Oxilift $version in $prefix"
        case :${PATH:-}: in
            *":$prefix/bin:"*) ;;
            *) say "Add $prefix/bin to PATH to run oxilift from a terminal." ;;
        esac
    elif [ "$version" != "$current" ]; then
        printf '%s\n' "$version"
    fi

    # Keep the new and previous releases, and any release a process still runs.
    in_use() {
        for exe in /proc/[0-9]*/exe; do
            case $(readlink -- "$exe" 2>/dev/null) in "$1"/*) return 0 ;; esac
        done
        return 1
    }
    for dir in "$root"/releases/*; do
        case ${dir##*/} in "$version" | "$current") continue ;; esac
        in_use "$dir" || rm -rf -- "$dir" || true
    done
}

{ main "$@" </dev/null; }
