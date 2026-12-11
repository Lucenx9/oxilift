<p align="center">
  <img src="crates/oxilift-gtk/data/icons/hicolor/scalable/apps/io.github.lucenx9.Oxilift.svg" width="96" alt="Oxilift icon">
</p>

<h1 align="center">Oxilift</h1>
<p align="center"><b>Portable apps. Native experience.</b></p>

Oxilift is a fast, lightweight, native AppImage manager for Linux, written in Rust.
It installs, integrates, updates and removes AppImages — a modern alternative to Gear Lever and AppImageLauncher.

> **Status:** early release for x86_64. Verification and remaining work are tracked in [`docs/PROGRESS.md`](docs/PROGRESS.md).

## Install Oxilift

```sh
curl -fsSL https://github.com/Lucenx9/oxilift/releases/latest/download/setup.sh | sh
```

This installs Oxilift into `~/.local` and lets it update itself. See the
[installation guide](#installing) for system requirements, the Debian, Ubuntu,
Fedora and Nix packages, and building from source.

## Demo

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/screenshots/import-demo.png">
  <img src="docs/screenshots/import-demo.gif" alt="Oxilift filters the library to find Upscayl, shows its AppImage details and SHA-256 checksum, then installs it and opens its overview.">
</picture>

<sub>Importing Upscayl from Downloads into the app menu. <a href="https://oxilift.github.io/#import-demo">Watch the video with playback controls</a>. Captured in Oxilift 0.1.2 with a sample library at <a href="https://github.com/Lucenx9/oxilift/commit/df181d79d93edeb0c9083a77beb45adee58d28f1">commit df181d7</a>.</sub>

<details>
<summary>Screenshots</summary>

<p align="center">
  <img src="docs/screenshots/library-dark.png" width="49%" alt="Dark library list with installed versions and a Locate action for a moved AppImage">
  <img src="docs/screenshots/library-light.png" width="49%" alt="Light library grid with Launch, Details and Import actions">
</p>
<p align="center">
  <img src="docs/screenshots/import-light.png" width="49%" alt="Upscayl import review with the destination folder and desktop integration choices">
  <img src="docs/screenshots/details-dark.png" width="49%" alt="Upscayl overview showing desktop integration, the GitHub update source and checksum policy">
</p>
<p align="center">
  <img src="docs/screenshots/updates-dark.png" width="49%" alt="Obsidian and Krita updates, with a separate Compare file action for FreeCAD">
  <img src="docs/screenshots/settings-light.png" width="49%" alt="Language choices in Appearance settings">
</p>

</details>

## Features

- **Library** of installed AppImages with search, filters, list and grid views, and drag-and-drop install.
- **Moved AppImages** can be reconnected to their existing library entry. Choose **Locate…** and select the original file in its new folder.
- **Watched folders** surface AppImages that are ready to import. The library shows which apps are in the app menu and which have updates available.
- **Desktop integration**: menu entry, icon, URL scheme handlers, optional PATH entry.
- **Updates** from GitHub Releases, Codeberg, GitLab Releases, direct HTTPS downloads and zsync, with batch updates, staging while the app runs, checksum verification and history.
- **Update sources** identify apps that manage their own updates. For an AppImage without update information, review a suggested GitHub match or [configure a source](docs/USAGE.md#configuring-update-sources).
- **App overview** shows desktop integration and the update source. Open the Versions tab to roll back to a kept version after closing the app.
- **Import review** reads the AppImage without running it. Check its type, system compatibility, SHA-256 checksum and signature presence, then choose how to store the file and integrate it with your desktop.
- **Launch options**: arguments and environment variables per app.
- **Clean removal** with itemized cleanup.
- **Languages**: English, Italian, German, Spanish, French, Simplified and Traditional Chinese, and Portuguese for Portugal and Brazil. Choose one in **Settings → Appearance → Language** to switch immediately, or keep **Auto** to follow your system language.

## Installing

Choose an installation method based on your system and how you want to update Oxilift.

| Method | Supported systems | How Oxilift is updated |
| --- | --- | --- |
| [Binary installer](#from-a-binary-release) | x86_64 glibc distributions with GTK 4.14 and libadwaita 1.5 or newer | Oxilift updates its copy in `~/.local` itself |
| [APT repository](#debian-ubuntu-and-fedora-packages) | Ubuntu 24.04, Debian 13 | APT offers new versions with your other system updates |
| [DNF repository](#debian-ubuntu-and-fedora-packages) | Fedora 44, Fedora 45 | DNF offers new versions with your other system updates |
| [Nix flake](#nix) | x86_64 Linux with flakes enabled | You upgrade the profile or flake input |
| [Source](#from-source) | Distributions with the build dependencies | You rebuild and reinstall |

All installation methods use the same library and settings for your user account.
To change methods, see
[Switching installation methods](#switching-installation-methods).

### From a binary release

The [binary installer](#install-oxilift) downloads the latest release, verifies
its SHA-256 checksum and installs it into `~/.local` without sudo or a Rust
toolchain. Oxilift then appears in your application menu. To run `oxilift` from a
terminal, or from launchers that search `PATH` such as `dmenu_run`, add
`~/.local/bin` to `PATH`.
To install elsewhere, append `-s -- --prefix DIR` to `sh`.

Releases need an x86_64 distribution based on glibc, with GTK 4.14 and
libadwaita 1.5 or newer. Ubuntu 24.04, Debian 13, Fedora 40, Linux Mint 22,
openSUSE Tumbleweed, Arch Linux and later releases qualify. Debian 12 and
Ubuntu 22.04 are too old. For NixOS, see [Nix](#nix). When
GTK or libadwaita is missing, the installer offers to install them with your
package manager and asks for your password through `sudo`. To install them
yourself, use the command for your distribution:

| Distribution | Command |
| --- | --- |
| Debian, Ubuntu, Linux Mint | `sudo apt install libgtk-4-1 libadwaita-1-0` |
| Fedora | `sudo dnf install gtk4 libadwaita` |
| Arch Linux and derivatives | `sudo pacman -S --needed gtk4 libadwaita` |
| openSUSE | `sudo zypper install libgtk-4-1 libadwaita-1-0` |

For Oxilift to appear under **Open With** for AppImage files, install
`desktop-file-utils` if your distribution lacks it.

While Oxilift is open, it checks for newer stable releases at the interval in
**Settings → Updates** and respects the metered connection setting. It verifies
the archive and switches to the complete new installation for the next launch.
When it is ready, hover over or Tab to **Restart to update** next to Settings
to read the release notes. Use the arrow keys to scroll. Activate the button
to reopen Oxilift immediately. You can turn off
automatic updates under **Update Oxilift automatically**. These controls are
available for installations created by `setup.sh`. To check immediately, choose
**Settings → Updates → Oxilift updates → Check now**. Running the install command
again also updates Oxilift, or repairs a damaged installation.

To go back to the previous version after an update, turn off
**Update Oxilift automatically** and **Check while Oxilift is closed** in
**Settings → Updates**. Quit Oxilift, then switch the active release:

```sh
ls ~/.local/lib/oxilift/releases
ln -sfn releases/X.Y.Z ~/.local/lib/oxilift/current   # a version from the list
```

To uninstall from the default prefix, run the following. After `--prefix DIR`,
use `DIR` in place of `~/.local` and set `share=DIR/share`. Your settings in `~/.config/oxilift` and
the AppImages in your apps folder are kept.

If background checks are enabled, turn them off in **Settings → Updates**
before uninstalling. This stops and removes the user timer.

```sh
share=${XDG_DATA_HOME:-$HOME/.local/share}
rm -rf ~/.local/lib/oxilift ~/.local/bin/oxilift \
    "$share/applications/io.github.lucenx9.Oxilift.desktop"
find "$share/icons" "$share/metainfo" -lname '*/lib/oxilift/current/*' -delete
```

### Debian, Ubuntu and Fedora packages

The x86_64 packages support Ubuntu 24.04, Debian 13, Fedora 44 and Fedora 45.
Use `sudo` to install Oxilift into `/usr` with its dependencies, including
GTK and libadwaita. Your package manager handles Oxilift updates.

If Oxilift is already installed with `setup.sh`, remove that installation
first. See [Switching installation methods](#switching-installation-methods).

Add the signed Oxilift repository once, then install the package from it. The
commands download the project's signing key from
`https://lucenx9.github.io/oxilift/oxilift-archive-key.asc`, and your package
manager uses it to verify the repository.

**APT** (Ubuntu and Debian; the commands use `curl`)

```sh
sudo install -d -m755 /etc/apt/keyrings
key=$(mktemp)
curl -fsSLo "$key" https://lucenx9.github.io/oxilift/oxilift-archive-key.asc &&
  sudo install -m644 "$key" /etc/apt/keyrings/oxilift.asc
rm -f -- "$key"
sudo tee /etc/apt/sources.list.d/oxilift.list >/dev/null <<'EOF'
deb [arch=amd64 signed-by=/etc/apt/keyrings/oxilift.asc] https://lucenx9.github.io/oxilift/apt/ ./
EOF
sudo apt update
sudo apt install oxilift
```

APT offers new Oxilift versions with your other system updates when you run
`sudo apt update && sudo apt upgrade`. To install them unattended, allow the
`Oxilift` origin in your [unattended-upgrades configuration](https://ubuntu.com/server/docs/how-to/software/automatic-updates/).

**DNF** (Fedora)

```sh
sudo tee /etc/yum.repos.d/oxilift.repo >/dev/null <<'EOF'
[oxilift]
name=Oxilift
baseurl=https://lucenx9.github.io/oxilift/rpm/
gpgkey=https://lucenx9.github.io/oxilift/oxilift-archive-key.asc
gpgcheck=1
repo_gpgcheck=1
EOF
sudo dnf install oxilift
```

DNF asks you to accept the signing key the first time. Run `sudo dnf upgrade`
to get new Oxilift versions with your other system updates. Configure
[`dnf5-automatic`](https://dnf5.readthedocs.io/en/latest/dnf5_plugins/automatic.8.html)
if you want the system to apply them in the background.

To install without the repository, download the `.deb` or `.rpm` file from the
[release page](https://github.com/Lucenx9/oxilift/releases/latest). Install it with
`sudo apt install ./oxilift_VERSION_amd64.deb`, or import the signing key with
`sudo rpmkeys --import https://lucenx9.github.io/oxilift/oxilift-archive-key.asc`
and run `sudo dnf --setopt=localpkg_gpgcheck=1 install ./oxilift-VERSION-1.x86_64.rpm`
to verify and install the RPM. To update a downloaded package, install the new
file or enable the repository to get updates through your package manager.

To uninstall, turn off **Check while Oxilift is closed** in
**Settings → Updates** if you enabled it, then run `sudo apt remove oxilift`
or `sudo dnf remove oxilift`. Your settings and AppImages are kept.

### Nix

On x86_64 Linux, enable the `nix-command` and `flakes` features, then install
from the stable release branch:

```sh
nix profile install github:Lucenx9/oxilift/stable#oxilift
```

The `stable` branch moves to each new release after it is published. Refresh
the flake when you upgrade so Nix checks for the latest release.

```sh
nix profile upgrade --refresh oxilift
```

For a declarative configuration, use that flake as an input and add its
`packages.x86_64-linux.oxilift` to your packages. Update the input in your
lockfile and rebuild to apply a new release. Follow a `vX.Y.Z` tag to keep
an installation at a specific version.

To uninstall a profile installation, turn off **Check while Oxilift is
closed** in **Settings → Updates** if you enabled it, then run
`nix profile remove oxilift`.

For direct AppImage launches on NixOS, enable `programs.appimage.enable` and
`programs.appimage.binfmt` in your system configuration. See
[AppImage on NixOS](https://wiki.nixos.org/wiki/Appimage).

### Switching installation methods

Install Oxilift with one method at a time. The desktop entry of a `setup.sh`
installation in `~/.local` takes precedence over the packaged or Nix one,
and its launcher can come first in `PATH`. To switch from it to a package or Nix:

1. In **Settings → Updates**, turn off **Check while Oxilift is closed**.
2. Quit Oxilift and run the uninstall commands under
   [From a binary release](#from-a-binary-release).
3. Install Oxilift with the new method. Turn background checks on again if
   you want them.

To switch from a package or Nix to another method, uninstall it as described
in its section first. These uninstall steps keep your library, settings and
AppImages.

### From source

From source, into `~/.local` (binary, desktop entry, metainfo, icons, translations):

```sh
sudo apt install libgtk-4-dev libadwaita-1-dev gettext python3 curl xz-utils   # Debian/Ubuntu
build-aux/install.sh            # or: build-aux/install.sh /usr/local
```

For the default user prefix, an absolute `XDG_DATA_HOME` sets the location
for the desktop entry, icons and metainfo.

The installer includes the checksum-pinned DwarFS readers in
`libexec/oxilift` for native and AppImage builds. Source builds can point
`OXILIFT_DWARFS_TOOLS` at an absolute directory containing DwarFS 0.15.10
`dwarfsck` and `dwarfsextract`. Oxilift also checks the system bin directories.

For native distribution packages, `build-aux/install.sh /usr --system-dwarfs`
skips the reader download. Declare compatible `dwarfsck` and `dwarfsextract`
tools as runtime dependencies. The AppImage build includes its own readers.

Some older AppImages need FUSE 2 to launch. On Ubuntu 24.04 and Debian 13,
install `libfuse2t64` if an AppImage reports a missing `libfuse.so.2`.
See [AppImage’s FUSE instructions](https://github.com/AppImage/AppImageKit/wiki/FUSE)
for other distributions.

## Use Oxilift from the command line

The `oxilift` command uses the same library as the desktop app and works
without a display. Close the desktop app before you run these commands:

```sh
oxilift install ./app.AppImage
oxilift update --all
oxilift rollback obsidian
```

The [command line reference](docs/USAGE.md#command-line) describes every
command, its output and its exit status.

## Documentation

- [Using Oxilift](docs/USAGE.md): the command line, update checks while Oxilift is closed, and update source formats.
- [Design spec](docs/DESIGN.md) and [design decisions](docs/DECISIONS.md).
- [Progress](docs/PROGRESS.md): what is verified and what remains.
- [Comparison with other AppImage tools](docs/APPIMAGE-COMPARISON.md) (in Italian).

## Contributing

To build Oxilift, run the tests or add a translation, see
[`CONTRIBUTING.md`](CONTRIBUTING.md). To report a vulnerability, see
[`SECURITY.md`](SECURITY.md).

## Privacy

See the [privacy notice](https://oxilift.github.io/privacy/) for information about the desktop app, website, and support.

## License

Oxilift is licensed under the [GNU General Public License](LICENSE), version 3
or any later version (`GPL-3.0-or-later`).
