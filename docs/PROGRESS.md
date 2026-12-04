# Progress

## Milestone 1 — Workspace + core inspection ✅
**Works**
- Cargo workspace (`oxilift-core`, `oxilift-gtk`), CI (fmt, clippy `-D warnings`, test, release build on Ubuntu 24.04 with GTK4/libadwaita dev packages).
- `appimage::inspect(path) -> AppImageInfo`: type (magic at offset 8), arch (ELF `e_machine`), size, SHA-256, squashfs compression, app id, name, version, summary, categories, MIME types, embedded `.desktop`, icon bytes (`.DirIcon` → `Icon=` at root → largest hicolor), raw `.upd_info`, signature/key presence, glibc requirement (heuristic), self-updater heuristic.
- Never executes the AppImage; reads the payload in place with backhand.
- Tests build tiny real AppImages in-test (`oxilift_core::testing::Fixture`: minimal ELF runtime with AppImage sections + backhand-written squashfs). Also verified by hand against the real `appimagetool` AppImage (`cargo run -p oxilift-core --example inspect -- file.AppImage`).

**Stubbed / limits**
- Type 1 payloads are not read (see D2).
- glibc requirement is heuristic (D3).

## Milestone 2 — Library + integration ✅
**Works** (all covered by tests against a temp `$HOME`)
- `paths` (XDG), `config` (`config.toml` with defaults for every setting in `Settings.dc.html`, atomic save).
- `Library`: persistence, install (move / copy / adopt in place), install-as-update when the app id exists (previous file kept for rollback, pruned to *N* versions), rollback, per-app settings (`update_settings`), `find_unmanaged` over the apps folder + watched folders, `mark_launched`.
- `integration`: `oxilift-<id>.desktop` with `Exec` through the stable launcher link (launch args/env included, field codes kept), icon into hicolor (nearest standard size or scalable), MIME/URL handlers on/off, optional `~/.local/bin` link that never overwrites foreign files, cache refresh when tools exist.
- Removal: `removal_plan` lists every path with sizes (AppImage, kept versions, integration files, launcher, metadata, user-data candidates unticked by default) and `remove` deletes exactly the selection and reports bytes freed.
- `launcher`: detached launch with args/env; running detection through `/proc/*/exe` and `APPIMAGE=`; refusing to replace/remove a running app.

**Known issues**
- User-data detection is a name heuristic (D9).
