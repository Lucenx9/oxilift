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

## Milestone 3 — App shell + Library screen ✅
**Works** (checked by running the app against a demo `$HOME` — `cargo run -p oxilift-core --example demo_home --features test-support -- <dir>` — in dark, light, grid, compact and empty states)
- `AdwApplication` (`io.github.lucenx9.Oxilift`, opens files passed on the command line), tokens-driven theme with copper accent that follows the system light/dark scheme, keyboard shortcuts (Ctrl+K/F search, Ctrl+O add, Ctrl+U updates, Ctrl+, settings, F5 reload, Ctrl+W, Ctrl+Q).
- Sidebar (216 px): brand, Library/Updates/Import nav with counts, Locations (filter the list by folder), Update sources with counts, two-segment storage meter (current vs kept versions), Settings. Below 900 px it becomes a 52 px icon rail; the library hides Size/Source/Last used, the search field and the sort menu, and Add becomes icon-only.
- Library header (title + count, search, check-for-updates, Add AppImage), segmented filter chips with counts (All / Integrated / Updates / Unmanaged), sort menu (recently used / name / size / recently installed), list (ColumnView, 44 px rows) and grid (GridView cards) views — the view choice is saved in `config.toml`.
- Unmanaged banner with Review, status chips that never rely on color alone, double-click/Enter launches, Delete asks to remove.
- Empty state (Choose file…, Adopt N from Downloads), loading skeleton with progress, error card with Retry, “no results” state.
- Drag and drop anywhere: full-window drop zone with file name and size; dropped/chosen files are installed with the configured defaults (move/copy), toasts report the result.
- Library loading/inspection runs on a tokio worker pool bridged to the GLib main loop.

**Stubbed / not yet wired**
- Details (row chevron) and Remove (Delete key) emit actions the window ignores until Milestone 4.
- Updates/Import/Settings pages are placeholders (Milestones 5–7); the Updates badge, update chips and “last checked” footer show nothing until the update checker is wired (Milestone 6).
- Source classification in the sidebar is a temporary heuristic in `backend::source_kind` until `updates::classify` lands.
- Drop/Add installs directly; the 4-step import flow replaces this in Milestone 5.
- No UI tests; layout was verified by screenshots under Xvfb.
