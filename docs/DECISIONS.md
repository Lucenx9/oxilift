# Decisions

Choices made while implementing the design. Newest last.

## D1 — Plain gtk-rs, widgets built in Rust (no Relm4, no `.ui` templates)
Relm4 adds a second component model on top of GObject; for an app whose screens are
mostly libadwaita stock widgets (`AdwNavigationSplitView`, `AdwPreferencesPage`,
`GtkColumnView`) it buys little and makes `GtkColumnView` factories awkward.
Composite templates need `.ui` XML (or blueprint-compiler at build time) that the
type checker cannot see. Screens are therefore built in Rust with gtk-rs builders;
GObject subclassing is used only where GTK requires it (list item model objects).

## D2 — AppImage parsing never executes the file
`appimage::inspect` reads the ELF header with goblin, finds the payload at the end
of the furthest ELF structure (section table, sections, segments) and checks the
`hsqs` magic there, then reads the squashfs with backhand.
Type 1 (ISO 9660) images are obsolete: we report header facts (type, arch, size,
hash, update info at the fixed ISO offset) and do not read their payload.

## D3 — glibc requirement is a byte scan
The highest `GLIBC_2.x` symbol-version string in the main binary (Exec target in
`usr/bin`, else `AppRun`) is reported. It is a heuristic: it misses requirements
of bundled libraries and reports nothing for static binaries.

## D4 — Self-updating detection
An AppImage is treated as self-updating when it contains
`resources/app-update.yml` (electron-builder's auto-update config).

## D5 — Signatures: presence only
`.sha256_sig` / `.sig_key` are reported as present when non-zero. GPG validation is
out of scope; the UI says "signature present", never "signature valid".

## D6 — CodeScene: accepted "string-heavy arguments" in `desktop_entry`
The `.desktop` reader/writer is a key/value API (`get(group, key)`,
`set(group, key, value)`); string arguments are its domain, and wrapping them in
newtypes would add ceremony without catching real bugs.
