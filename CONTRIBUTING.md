# Contributing to Oxilift

Report bugs and request features in
[GitHub issues](https://github.com/Lucenx9/oxilift/issues). To report a
security vulnerability, follow [`SECURITY.md`](SECURITY.md) instead.

Pull requests use the [pull request template](.github/pull_request_template.md).
[`AGENTS.md`](AGENTS.md) lists the branch and title conventions and the checks
for each kind of change.

## Repository layout

```
assets/icons/        Small app icon SVG source
build-aux/           install.sh, appimage.sh, update-pot.sh
crates/oxilift-core/ All logic: inspection, library, integration, updates (no GTK)
crates/oxilift-gtk/  The GTK 4 / libadwaita app; data/ holds CSS, icons, desktop entry, metainfo
po/                  Translations
design/tokens/       tokens.json (source of truth for the GTK theme)
docs/DESIGN.md       Screen-by-screen spec, interaction rules, toolkit mapping
docs/DECISIONS.md    Design decisions for inspection, installation, updates, rollback and removal
```

## Read the design documents first

All screens exist in dark and light themes, sized for a 1100 × 750 window with
a compact layout below 900 px. Read [`docs/DESIGN.md`](docs/DESIGN.md) before
you change the UI. Decisions are logged in
[`docs/DECISIONS.md`](docs/DECISIONS.md).

## Building

Oxilift needs Rust 1.92 or newer, GTK 4.14 or newer and libadwaita 1.5 or
newer. On Debian and Ubuntu, install the build dependencies:

```sh
sudo apt install build-essential libgtk-4-dev libadwaita-1-dev gettext python3 curl xz-utils
```

Download the DwarFS readers that the tests use, then build, test and run:

```sh
build-aux/dwarfs-readers.sh "$PWD/target/readers"
export OXILIFT_DWARFS_TOOLS="$PWD/target/readers"
cargo test --workspace --locked
cargo run -p oxilift-gtk
```

Before you open a pull request, run the formatting and lint checks from CI:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy --manifest-path fuzz/Cargo.toml --all-targets --locked -- -D warnings
```

CI checks the locked Rust dependencies with `cargo-deny` and audits the
GitHub Actions workflow with `zizmor`. The native smoke test installs to a
temporary prefix, launches Oxilift under Xvfb, and checks its AppImage file
association. The development AppImage build runs on manual dispatch.
[`.github/workflows/ci.yml`](.github/workflows/ci.yml) has the complete list
of checks and their dependencies.

To install a source build, see [From source](README.md#from-source).

## Translations

Run `build-aux/update-pot.sh` to extract strings into `po/oxilift.pot`. To add a language, copy the template to `po/<lang>.po` and add its code to `po/LINGUAS`. Use `msgmerge -U po/<lang>.po po/oxilift.pot` to refresh an existing translation. Cargo compiles and bundles the listed catalogs when you build Oxilift. To preview a compiled override, place it at `<directory>/<lang>/LC_MESSAGES/oxilift.mo` and set `OXILIFT_LOCALEDIR=<directory>`.
