<p align="center">
  <img src="assets/icons/oxilift.svg" width="96" alt="Oxilift icon">
</p>

<h1 align="center">Oxilift</h1>
<p align="center"><b>Portable apps. Native experience.</b></p>

Oxilift is a fast, lightweight, native AppImage manager for Linux, written in Rust.
It installs, integrates, updates and removes AppImages — a modern alternative to Gear Lever and AppImageLauncher.

> **Status:** in development — see [`docs/PROGRESS.md`](docs/PROGRESS.md). Milestones 1–7 (inspection, library, desktop integration, app shell, Library, Details, Import, Updates and Settings screens, notifications, shortcuts) are done; polish, accessibility, translations and packaging are next.

## Features (planned)

- **Library** of installed AppImages with search, filters, list and grid views, and drag-and-drop install.
- **Clear management state**: integrated, update available, or unmanaged (found but not integrated).
- **Desktop integration**: menu entry, icon, URL scheme handlers, optional PATH entry.
- **Updates** from embedded update info (GitHub Releases, zsync delta updates), with batch updates, staging while the app runs, checksum verification and history.
- **Honest sources**: apps that update themselves, or have no known source, are shown as such — with a detected match when one exists.
- **Rollback** to kept previous versions.
- **Import inspection**: type, arch, glibc, checksum, signature, before anything is copied.
- **Launch options**: arguments and environment variables per app.
- **Clean removal** with itemized cleanup.

## Repository layout

```
assets/icons/        App icon (full, small sizes, symbolic) as SVG + PNG
design/canvas/       Mockup source: one .dc.html per screen + canvas.json
design/tokens/       tokens.json (source of truth), Theme.qml, oxilift.css
docs/DESIGN.md       Screen-by-screen spec, interaction rules, toolkit mapping
```

## Design

All screens exist in dark and light themes, sized for a 1100 × 750 window with a compact layout below 900 px.
Read [`docs/DESIGN.md`](docs/DESIGN.md) first.

The `.dc.html` files in `design/canvas` are the mockup sources from the Claude design canvas. They use its runtime, so open them on the canvas rather than directly in a browser.

## Building

```sh
sudo apt install libgtk-4-dev libadwaita-1-dev   # Debian/Ubuntu
cargo test --workspace
cargo run -p oxilift-gtk
```

Rust stable, GTK 4 + libadwaita ≥ 1.5. `crates/oxilift-core` holds all logic (no GTK); `crates/oxilift-gtk` is the UI. Decisions are logged in [`docs/DECISIONS.md`](docs/DECISIONS.md).
