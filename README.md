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
- **Update sources** identify apps that manage their own updates. For an AppImage without update information, review a suggested GitHub match or [configure a source](#configuring-update-sources).
- **App overview** shows desktop integration and the update source. Open the Versions tab to roll back to a kept version after closing the app.
- **Import review** reads the AppImage without running it. Check its type, system compatibility, SHA-256 checksum and signature presence, then choose how to store the file and integrate it with your desktop.
- **Launch options**: arguments and environment variables per app.
- **Clean removal** with itemized cleanup.

## Repository layout

```
assets/icons/        Small app icon SVG source
build-aux/           install.sh, appimage.sh, update-pot.sh
crates/oxilift-core/ All logic: inspection, library, integration, updates (no GTK)
crates/oxilift-gtk/  The GTK 4 / libadwaita app; data/ holds CSS, icons, desktop entry, metainfo
po/                  Translations
design/tokens/       tokens.json (source of truth for the GTK theme)
docs/DESIGN.md       Screen-by-screen spec, interaction rules, toolkit mapping
```

## Design

All screens exist in dark and light themes, sized for a 1100 × 750 window with a compact layout below 900 px.
Read [`docs/DESIGN.md`](docs/DESIGN.md) first.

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

## Command line

```sh
oxilift list
oxilift list --json
oxilift install ./app.AppImage
oxilift check --scheduled
oxilift update --all
oxilift rollback obsidian
oxilift doctor
```

These commands use the desktop app’s library and work without a display.
`list --json` writes an array with `id`, `name`, `version` (or `null`) and
`path` for each installed app. It can run while the desktop app is open.

`install` takes one local AppImage, prints its library ID, and leaves the
original file in place. A relative apps folder resolves from your home directory.
Installation applies your integration defaults for new apps and keeps existing
settings when replacing an unambiguous match. Installing the same bytes again
succeeds without changing the existing installation. Close the desktop app
before installing from the command line.

Pass the AppImage file or a link to the file. Oxilift rejects paths that go
through one of its launchers because library updates can change those links.

`update --all` checks supported sources and applies available updates using the
configured checksum policy. An update for a running app is staged. Once the app
quits, open Oxilift or run `update --all` again to apply it. Releases that require
a file comparison are listed as **Release to check** and leave the installed
image in place. Apps without a supported source are reported and skipped.
When metered downloads are disabled, the command can still apply staged files.
It reports apps that need an unmetered connection and exits with status `1`
if any were deferred. Run it again on an unmetered connection.

`rollback APP` restores the most recently retained version and prints the app
ID. Use the ID from `list` or a unique app name or command name. Close the app
being rolled back before running the command.

`doctor` checks configuration, installed files, launcher links, and local
runtime support. It works while the desktop app is open. FUSE and DwarFS
availability are informational.

Close the desktop app before running `update --all` or `rollback`. Use `--help`
after a command for syntax. The exit status is `0` on
success, `1` on an operation failure, or `2` for invalid command arguments.
Diagnostics go to standard error.

## Checking for updates while Oxilift is closed

On a native installation with a systemd user manager, enable **Check while
Oxilift is closed** in **Settings → Updates**. The user timer follows **Check
automatically**, pauses on **Never**, and can catch up on a missed check when
you log back in. The service runs `oxilift check --scheduled` and exits when
the check finishes. The results appear in **Updates** when you open Oxilift.
**Settings → Notifications → Updates available** controls the desktop alert
for newly found releases.

The service checks the installed AppImages against their configured update
sources and defers on a metered connection if that option is enabled. You
can download or install from the Updates page or with `oxilift update --all`.

## Configuring update sources

Open the app’s **Details → Overview → Set source…**, or use **Set source…** in
**Updates**. Enter the publisher’s update string, GitHub repository or release
link, or one of these source formats.

| Source | Example |
|---|---|
| Latest stable release on Codeberg | `codeberg\|owner\|repo\|App-*.AppImage` |
| Latest release on GitLab.com | `gitlab\|group/subgroup/project\|App-*.AppImage` |
| Direct HTTPS download | `https\|https://example.org/downloads/App.AppImage` |
| Direct HTTPS download with a publisher’s SHA-256 file | `https\|https://example.org/download\|https://example.org/app.sha256` |

Release sources match `*` and `?` against asset filenames and prefer the
installed architecture. GitLab projects can be nested in subgroups. For a
direct download, you can also paste a bare HTTPS URL that ends in `.AppImage`.
A bare GitHub release or asset link follows the repository’s latest stable
release. Use the `https|` prefix to download from a fixed GitHub URL.

A configured checksum URL must serve a SHA-256 hash for the AppImage. A file
containing only the digest also works when the download URL has no filename.
For AppImages that rely on their filename for package identity, a server can
provide an AppImage filename in the download’s `Content-Disposition` header.
Without a checksum URL, the direct download appears under **Release to
check**. **Compare file** checks whether its bytes differ from the installed
AppImage. Installation still follows your checksum setting.

## Building

```sh
build-aux/dwarfs-readers.sh "$PWD/target/readers"
export OXILIFT_DWARFS_TOOLS="$PWD/target/readers"
cargo test --workspace
cargo run -p oxilift-gtk
```

CI checks the locked Rust dependencies with `cargo-deny` and audits the
GitHub Actions workflow with `zizmor`. The native smoke test installs to a
temporary prefix, launches Oxilift under Xvfb, and checks its AppImage file
association. The development AppImage build runs on manual dispatch.

## Translations

Choose **Settings → Appearance → Language** to switch immediately. **Auto** follows your system language. Oxilift includes English, Italian, German, Spanish, French, Simplified and Traditional Chinese, and Portuguese for Portugal and Brazil.

Run `build-aux/update-pot.sh` to extract strings into `po/oxilift.pot`. To add a language, copy the template to `po/<lang>.po` and add its code to `po/LINGUAS`. Use `msgmerge -U po/<lang>.po po/oxilift.pot` to refresh an existing translation. Cargo compiles and bundles the listed catalogs when you build Oxilift. To preview a compiled override, place it at `<directory>/<lang>/LC_MESSAGES/oxilift.mo` and set `OXILIFT_LOCALEDIR=<directory>`.

Rust 1.92 or newer, GTK 4 + libadwaita ≥ 1.5. `crates/oxilift-core` holds the application logic and `crates/oxilift-gtk` provides the UI. Decisions are logged in [`docs/DECISIONS.md`](docs/DECISIONS.md).

## Privacy

See the [privacy notice](https://oxilift.github.io/privacy/) for information about the desktop app, website, and support.

## License

Oxilift is licensed under the [GNU General Public License](LICENSE), version 3
or any later version (`GPL-3.0-or-later`).
