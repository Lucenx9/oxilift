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

## D7 — Installed layout
- Current AppImage: `<apps dir>/<original file name>` (default `~/Applications`).
- Stable launcher: `~/.local/share/oxilift/bin/<app-id>` → current AppImage. Menu
  entries and PATH links point here, so updates/rollbacks only re-point one symlink.
- Kept versions: `~/.local/share/oxilift/versions/<app-id>/<sha12>-<file name>`.
- Saved `.desktop` template + icon: `~/.local/share/oxilift/apps/<app-id>/`, so
  integration can be re-applied without re-reading the AppImage.
- Library: `~/.local/share/oxilift/library.json` (JSON, atomic writes).

## D8 — Library is the only writer
`Library` methods do the filesystem work, re-apply integration and save before
returning; integration is idempotent (`integration::apply` converges to the switches).
`Library::install` refuses to replace a running app (`LibraryError::Running`); the
updates module stages instead.

## D9 — User-data detection is heuristic and opt-in
The removal plan lists existing `~/.config|.local/share|.cache/<name|id>` and
`~/.<name>` folders, unticked unless *Remove app data* is enabled in Settings.

## D10 — Icon cache refresh
`update-desktop-database` runs when present. `gtk-update-icon-cache` runs only if
the user's hicolor folder has an `index.theme`; creating a cache without one can hide
icons other tools install later.

## D11 — CodeScene in tests
"Large assertion blocks" in scenario tests are accepted: each test checks one
end-to-end outcome whose facts belong together.

## D20 — Verify downloads before changing the library

The updater streams into a private directory under the library's apps folder.
A checksum mismatch or cancellation discards the temporary file. The updater
moves a verified image into staging if the current app is running and checks
again every three seconds or on request. The library still owns installation
and rollback. The updater records the result in atomic, bounded JSON history.

## D21 — Try zsync reconstruction before a full download

For the legacy MD4 control format, the updater uses a rolling checksum to find
reusable blocks in the installed file. It coalesces adjacent missing blocks and
sends one HTTP Range request per span. It verifies the reconstructed SHA-1 and
any published asset checksum before installation. Errors discard the partial
image and restart with a full download. History counts payload bytes received
during both attempts and marks successful delta transfers.
