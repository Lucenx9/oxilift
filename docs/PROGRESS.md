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
