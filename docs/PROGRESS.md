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
- `paths` (XDG), `config` (`config.toml` with defaults for each setting and atomic saves).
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
- Screenshots up to this point were taken with an empty `GTK_THEME`, i.e. without libadwaita's stylesheet; re-checked under libadwaita in Milestone 4 (D15).

## Milestone 4 — Details screen ✅
**Works** (checked in the running app against the demo `$HOME`, dark and light, 1100 px and 800 px)
- Opens from the list's chevron or by activating a grid card (D17); Back, Escape and Alt+Left return to the library; the page follows library reloads and leaves if the app disappears.
- Hero: 56 px icon, name, meta chips (version, arch, size, type · compression, integration state), Launch, *Update to x.y.z* when an update is known, overflow menu (Show in File Manager, Copy Path, Remove…).
- Tabs: Overview · Versions *n* · Launch options · Files & data. Overview is two columns, one column below 820 px.
- Desktop integration switches (menu entry, icon, URL/file handlers, add to PATH) save on toggle and re-integrate; verified on disk (PATH link created, `.desktop` rewritten).
- Launch arguments & environment: summary card + editor with validation (bad variable names and unclosed quotes are reported, nothing is saved); saved options reach `library.json`, the menu entry's `Exec` (quoted) and Launch in Oxilift (launch now passes them — it ignored them before).
- Update source card from `updates::classify` (GitHub Releases owner/repo, channel, asset pattern, zsync delta; zsync URL; in-app; unknown) with verification status (SHA-256 policy, signature presence) and a validated *Set/Change source…* override.
- Versions & rollback card (current, kept versions with Roll back, available update row); File card (location, SHA-256, App ID, data folders with sizes, copy path, show in file manager); installed-files list.
- Remove dialog (shared with the library's Delete key): grouped items with every path listed, user data unticked by default, total freed in the destructive button; verified end to end (AppImage, menu entry, icon, PATH link and record removed, toast with bytes freed).
- Core fix: removal plans counted kept versions twice (file + their folder); covered by a test.

**Stubbed / not yet wired**
- "Checked … ago" shows *Not checked yet* and *Install*/*Update to* jump to the Updates page, which is still a placeholder (Milestone 6).
- Rollback is exercised by core tests; the demo apps have no kept versions, so the button was not clicked in the running app.
- The SHA-256 line states the policy, not a per-file result; per-download verification results come with the Updates screen.

## Milestone 5 — Import flow ✅
**Works** (checked in the running app against the demo `$HOME`, dark and light)
- Every way in (Add/Ctrl+O, drop, open-with, Adopt from Downloads) goes through Choose file → Inspect → Review & integrate → Install (D26). Several files queue up; the header shows *Step n of 4 · File k of m* and the sidebar swaps Locations/Sources for the four steps (done / current / to do, also announced to screen readers).
- Inspect runs in a worker with a spinner; unreadable files land on an error page (*Choose another file…*, *Skip to next file*/*Close*).
- Review: file card (icon from inside the AppImage, name, file name, version, size + squashfs compression, architecture, App ID, categories, raw update info), security & compatibility checklist (D27), *already installed* banner (installs as an update and keeps the old version; identical file → nothing to install, button disabled), integration checkboxes and menu name (defaults from the installed app or from Settings), install location with move/copy, footer with space used and free, *Install* / *Install update*. Escape cancels the file under review.
- Install re-inspects and refuses a file that changed since review; the done screen offers Launch, Show details and Import another / Next file. Verified on disk: Obsidian 1.8.4 imported over 1.7.7, moved into `~/Applications`, 1.7.7 kept for rollback.
- Merged the update-engine hardening (16 review findings, D22–D25); the UI now also shows `gh-releases-direct` sources.

**Stubbed / not yet wired**
- *Change…* next to the install location opens Settings, still a placeholder (D28, Milestone 7).
- The release checksum isn't compared at import time (D27).
- An external review of Milestones 3–4 found 10 UI issues; fixed in the following commit (see *Review fixes after Milestone 5*).

### Review fixes after Milestone 5
From an external review of the GTK app (Milestones 3–4), all fixed:
- Details: a toggled switch now refreshes the hero status and file lists (it left them stale), ignores saves that finish after another app was opened, and keeps keyboard focus on the switch; leaving Details forgets the app so reopening starts fresh; *Roll back* re-enables after a failure; the environment editor lets Tab move focus and is labelled for screen readers; *Set source…* explains why a string is invalid.
- Library: compact mode (below 900 px) has a search bar under the header (Ctrl+K works there) and an icon sort menu. Delete while typing in search no longer opens the Remove dialog.
- Window: only the latest reload applies its result; disk size, `config.toml` writes and the installed-files scan run off the GTK thread; decoded icons are cached between list binds.
- Leaks: menu actions and dialogs no longer hold strong references to their own widgets.
- Rail: the Updates button says how many updates there are; the active page is exposed as selected.

Verified in the running app: compact search filters and Delete in the field is ignored; turning off Krita's menu entry flips the hero chip to *Not integrated* and removes the `.desktop` file.

### Review fixes for Milestone 5 (import)
From an external review of the import flow (15 findings), all fixed:
- Install takes exactly the reviewed bytes: a private copy (following a symlink) is checked against the shown SHA-256 before the library lock is taken, then installed; the user's file is removed after a Move only if it is still the same file (D29). Core tests cover a file swapped after review, a symlink moved, and a stale review.
- A review no longer undoes later changes: it refuses if the installed app changed since, and only writes integration and menu name, keeping launch options and update source. Replacing an app always keeps one version, so the banner's rollback promise holds with *Keep versions* at 0.
- Launching a managed app holds the library lock through the spawn, so an update can't replace an app in the instant it starts.
- A failed install goes back to the same review with the choices made (Copy stays Copy); a changed file gets a fresh review with a translated explanation.
- *Change file* keeps the current review until the chooser returns files, then reviews those in its place.
- A quiet save in Details (a switch) no longer rebuilds the launch editor and its unsaved draft.
- Off the GTK thread: glibc detection, free space, the done screen's running-app scan, and icon decoding (the library snapshot decodes icons in its worker).
- Focus lands on *Install* (or *Cancel*) when the review appears, so Escape always reaches it; the full SHA-256 is shown, selectable.
- Files that arrive while a result is on screen update *File k of m* and the *Next file*/*Import another* and *Skip*/*Close* labels.
- Compact mode with an active search opens the search bar instead of hiding the query.
- Config writes finish at shutdown; the write sequence advances only after a successful write.
- The invalid update source message is translatable.

## Milestone 6 — Updates UI ✅
**Works** (checked in the running app against the demo `$HOME`, real network checks)
- Updates page: header with *Checked … ago*, *Check now* (also Ctrl+U) and *Update all n*; **Available** with version change (new version in copper), size and source, and per-job controls: Update → Queued (cancel) → Downloading with progress bar, amount, speed and time left (pause) → Paused (resume, cancel) → Verifying → Verified + Install → Staged note → Installed; Failed shows the reason and Retry. **Couldn’t check** lists check errors; **Not checked automatically** lists in-app updaters and apps with no source, with *Use GitHub* when a likely repo was found and *Set source…* (opens Details). **History** pane on the right (hidden below 820 px).
- Sidebar: Updates badge, and a *Download queue* card while downloads run (on the Updates page).
- Checks run 5 s after start and then whenever the interval in Settings is due; policy *Notify* only checks, the others queue downloads. Downloads pause on metered connections (GNetworkMonitor). Updates started by hand don't ask again; *Download and ask* waits on Install.
- What the last check found survives a restart, minus apps that changed since (D30).
- Details' *Update* buttons start the update and open the page.
- Seen in the running app: real checks found FreeCAD 26.3 (GitHub) and Krita 5.3.5 (zsync); FreeCAD downloaded with live progress, speed, ETA and the queue card; Krita failed with *no published SHA-256 checksum* (the default policy) and landed in History; demo apps with fake sources show under *Couldn’t check*.

**Stubbed / not yet wired**
- Paused, Verifying, Verified/Install, Staged and Installed rows were not reached in the running app (that needs a full release download); the engine behind them is covered by core tests.
- No *Restart app* button for a staged update: Oxilift can't stop another app, so the row explains that the update applies when the app quits (D30).
- Check errors are the engine's English text; translating them is part of the gettext pass (Milestone 8).
- *Update all* also retries failed updates.

## Milestone 7 — Settings, notifications, shortcuts ✅
**Works** (checked in the running app against the demo `$HOME`, dark and light)
- Settings (Ctrl+,) replaces the window's sidebar with its own: back, the six sections (click scrolls to one), and the version with GTK/libadwaita/display/desktop. Two-column grid of grouped rows, one column when narrow; below 900 px the sidebar gives way to a back button. *Search settings* filters rows and sections. Every change saves at once (D31).
- Storage: apps folder (*Change…*; new apps go there, installed ones stay), versions to keep (stepper, with the space kept versions use), pre-tick app data on removal. Updates: interval, policy, delta, metered — handed to the updater immediately. Desktop integration: *New AppImages* (Ask / Integrate automatically / Run once, D33), watch folders (chips, *Add…*, remove), *Open .AppImage files with Oxilift*. Appearance: theme cards, copper/system accent, density (compact rows). Notifications: updates available, update installed, errors always on. Advanced: config file (*Open*), log level (applies live unless `OXILIFT_LOG` is set), system check (FUSE, glibc, desktop portal) and *Export report* (token left out).
- Notifications (D32): a check that finds new versions, an installed update and a failed update; a toast instead while the window has focus; clicking a notification opens Updates.
- Keyboard shortcuts window (Ctrl+?), built from the same accelerators.
- Seen in the running app: theme switch (radio and swatch click) applied and saved, compact density, search, section scroll, system check (*FUSE 3 · glibc 2.41 · portal available*), compact layout with back button, shortcuts window; *Integrate automatically* installed a file opened with Oxilift (Upscayl) without the review screen.
- Core: `Library::set_apps_dir` (test).

**Stubbed / not yet verified**
- Desktop notifications weren't seen: the screenshot session has no notification server. The update-event toasts (found, installed, failed) weren't seen either; only the code is in place.
- *Open .AppImage files with Oxilift* needs Oxilift's desktop entry installed (packaging, Milestone 8); from a build folder it explains that instead.
- *Change…* (folder), *Add…* (watch folder), *Export report* and *Open* use the file chooser/launcher portals and weren't clicked in the headless session.
- Run once starts the file directly; it isn't added to the library.
- An external review of Milestone 6 (22 findings) is addressed below.

### Review fixes for Milestone 6
**Fixed** (core tests where noted; the GTK parts build and the Updates page was re-checked in the running app)
- Reviewed installs (D29): the inspected bytes are hashed from the same open file; the review records the installed app's file *and* integration/menu name (`Seen`), so a change made in Details meanwhile makes it stale (test); a Move deletes the original only if it still has the reviewed bytes (test: a rewrite after staging keeps it); placing a file never overwrites an existing one (hard link, then unlink); a removal plan is refused once the app changed (test).
- *Update*/*Retry*: an app is marked "don't ask again" only when a job really started; retrying a job recovered after a restart (which doesn't know its source) runs a check first.
- A check no longer overwrites what an in-flight job is downloading, and drops finds for apps updated while it ran.
- *Check now* and Ctrl+U follow the update policy, like scheduled checks.
- The shutdown config write happens only after a change; a config that doesn't parse is kept as `config.toml.broken` instead of being overwritten with defaults.
- Rows say *Verified* only with a published checksum (*Not verified* otherwise, *Downloaded* for a recovered job).
- History is copied out of the updater without waiting on its disk write; it shows newest first (it was reversed).
- The review screen's icon is decoded on the worker; an installed app's icon is decoded there too and cached; rows never decode on the GTK thread (a miss shows the monogram).
- "App is running" errors read *Quit {name} first, then try again.* (translatable).
- Updates whose source names no version still count (badge, chips, *Update all*); Details' *Update* button follows the latest check.
- The last check is saved atomically. Progress, time left and the queue total count bytes reused by delta updates (test); queue speed counts only running downloads.
- An empty Available section says *Not checked yet*, *No updates found* (some apps couldn't be checked) or *Everything is up to date*.
- GitHub lookups that found nothing aren't repeated within a session.

**Second review of these fixes** (13 findings; all addressed)
- A moved original is renamed aside before it is checked, so a file that replaces it meanwhile is never the one deleted; if the check fails it is linked back without replacing anything.
- Placement on filesystems without hard links copies (no-clobber) instead of renaming.
- A removal plan also records the AppImage's inode, size and mtime: a file swapped in at that path since makes it stale (test).
- *Verified* / *Not verified* now come from the engine (a new `Downloaded` event says whether the download was checked against a published checksum; test), not from the check's metadata.
- A finished check redraws only Details' hero and versions, so an unsaved launch-options draft survives.
- Retrying a recovered job without a known source checks, then starts the update itself.
- Finds for apps changed during a check (updated, re-imported) are dropped; a job started by hand is marked queued at once, so a check can't swap what it downloads.
- *Open* config file writes it first even when unchanged, and says when opening fails. An unreadable config is set aside under a timestamped name; if it can't be moved, the session doesn't write the config.
- A failed GitHub lookup is tried again on the next check.
- Last-check results load before recovery jobs start (no library lock contention at startup); an older check never overwrites a newer save (test).
- *Everything is up to date* needs at least one app with a source checked (test).

**Known limits** (D29)
- A file managed in place is re-checked when staged, but a rewrite between staging and install isn't caught.
- A moved original still being written through an open handle after its check isn't caught.
- The installed app file's integrity isn't re-verified before replacing it.
- A possible keyboard-focus loss when a row re-renders (reported as plausible) wasn't reproduced; left as is.


## Milestone 8 — Polish, accessibility, translations, packaging ✅
**Works**
- Packaging: desktop entry and AppStream metainfo (`crates/oxilift-gtk/data/`, both pass `desktop-file-validate` and `appstreamcli validate`), `build-aux/install.sh` (binary, desktop entry, metainfo, icons, compiled translations under a prefix) and `build-aux/appimage.sh` (linuxdeploy + GTK plugin, with zsync update information, D34). Built locally: `dist/Oxilift-0.1.0-x86_64.AppImage` (29 MB) plus `.zsync`; the AppImage started with the demo home and showed the library.
- CI validates desktop metadata and smoke-tests the native install on Ubuntu 24.04. A manually dispatched job builds and uploads the development AppImage artifact.
- Translations (D35): `build-aux/update-pot.sh` extracts 381 strings (gettext, `fill`, `plural`, `n_` markers, `pgettext` contexts) into `po/oxilift.pot`; a complete Italian translation (`po/it.po`, passes `msgfmt --check`). Seen in the running app in Italian (Library, Updates). Check errors shown under *Couldn’t check* are mapped from the engine's error kinds to translatable text.
- Layout fixes found while translating (D36): row subtitles on the Updates page wrap instead of widening the page; the Library's source and last-used cells ellipsize; the search field shrinks to 160 px (natural ≈ 260 px) so the header fits above the 900 px compact breakpoint. Before, English also overflowed between 900 and 958 px, and Italian at 1100 px.
- Accessibility: icon-only buttons all have accessible names and tooltips (checked); filter chips and status chips use separate strings so languages can inflect them.
- README screenshots taken from the running app (`docs/screenshots/`, dark and light).

**Not verified / limits**
- The CI AppImage job hasn't run yet (no push from this session); the same script was run locally on Debian 13. An AppImage built on Debian 13 needs its glibc (2.41); CI's Ubuntu 24.04 build needs glibc 2.39.
- AppImage packaging uses pinned, checksum-verified linuxdeploy and GTK plugin downloads.
- Update failures shown on a row (*Update failed: …*) are still the engine's English text; check errors are translated. Results saved by an earlier English run stay English until the next check.
- The AppImage hasn't been tried on a desktop with a different icon theme; symbolic icons come from the host's theme.
- No screen-reader pass with Orca; accessibility was checked in code (names, roles, labels) only.

**Review of Milestones 7–8 and the second-round fixes** (16 findings; all addressed)
- With *Download and ask* or *Automatic*, finishing a check no longer panics (a `RefCell` borrow was held while queuing downloads), so every find is queued and announced.
- Removing an app deletes its AppImage only as a file: a folder found at that path is never deleted recursively (test). The running-app scan now comes before the stale-plan check, not between it and the deletion.
- *Run once* runs only files that are AppImages (ELF with the AppImage magic, read on a worker); anything else dropped or opened goes to the import steps.
- *Open* config file writes it only if it's missing or a change made in the app may still be saving, off the GTK thread; edits made by hand since startup are kept.
- The exported report hides URL queries, fragments and user info in update sources (test); the GitHub token was already hidden.
- Turning off *Open .AppImage files with Oxilift* removes only Oxilift from the AppImage defaults in `mimeapps.list`, keeping other choices (test). Turning it on finds Oxilift by desktop ID, so a fresh install works before the MIME cache is rebuilt; the switch is saved only if the system took the change, and goes back otherwise. `install.sh` rebuilds the desktop database.
- A download waiting for approval says *verified* only when it was checked against a checksum.
- A changed original that was moved aside is put back with a no-replace rename, which also works on filesystems without hard links (FAT).
- A retried update is started before the policy queues downloads, so the user's click still installs it without a second confirmation.
- Finds for apps changed during a check are dropped after the last network request (GitHub lookups), not before.
- *Previous versions to keep* goes from 1 to 10: an update always keeps the version it replaces (D37).
- The AppImage no longer forces X11 or an Adwaita `GTK_THEME` (D38); the build script moves only its own `.zsync` and fails if it's missing.
- Two checks finishing in the same second save in the order they were made (test).
- The import steps (*Choose file*, *Inspect*, *Review & integrate*) are translated; 386 strings in all.

**Not verified**
- The AppImage was rebuilt with the trimmed hook and ran (library shown, light theme followed the app setting) on an X11 session; not tried on a Wayland-only session.
- The file-handler switch was tested on `mimeapps.list` text, not against a live desktop.

**Review of those fixes** (8 findings; all addressed)
- Removal deletes recursively only what Oxilift expects to be a folder (the versions folder, the app's metadata folder, ticked user data). Everything else, including a previous version kept in the apps folder, is removed only as a file; a folder found there is left alone (test).
- The config is written by *Open* (or at quit) only if a change made in the app isn't on disk yet, or the file is missing. Changes already saved no longer cause hand edits to be overwritten later in the session.
- The report hides an update URL that doesn't parse, since it may still hold a credential (test).
- *Run once* accepts only AppImage types 1 and 2, as inspection does.
- The file-handler switch works on a worker and greys out meanwhile. It's off by default, since nothing is registered until it's turned on.
- Details shows at least one kept version, matching D37.
- `appimage.sh` deletes the old image and `.zsync` before packaging, so a stale sidecar can't pass its check.

**Known limit**
- *Run once* checks a dropped file, then runs it by name; a file swapped in between isn't caught. Whoever can swap it could also have changed it before the drop.

**Third review** (6 findings; all addressed)
- The report hides any update-source field that could hold a credential and isn't a readable URL (`?`, `#`, `@`, or a scheme), with or without a scheme (test).
- The file-handler switch shows what the system actually does: it is looked up when Settings opens and again after every change. Turning it on checks both AppImage types; if a desktop's own list (e.g. `gnome-mimeapps.list`) overrides either, the change is undone for both and a toast says why. Turning it off removes Oxilift from the defaults and added associations of the user's lists and the current desktops' lists, then marks it as not handling AppImages (`[Removed Associations]`, since its desktop entry declares the types), and checks the result. Checked against GIO in an isolated profile, including a `gnome-mimeapps.list` override and a fresh `gio mime` process.
- Removal treats a symlink as a file, so the launcher link and PATH link are removed even when they point at a folder that replaced the app (test). A folder where a file should be counts as freeing nothing in the dialog (test).
- *Quit* (Ctrl+Q) closes the windows and lets the app end, so the config write at shutdown never holds a visible window (checked: Ctrl+Q and Ctrl+W both exit).

**Fourth review** (5 findings; all addressed)
- A folder that holds a folder found where a file should be (e.g. a kept version in `versions/<id>/` replaced by a folder) is not removed either and counts as freeing nothing; checked again at removal time, so a replacement after the dialog opened is caught too (test).
- A failed enable puts the user's `mimeapps.list` and desktop lists back byte for byte, so a previous default isn't lost and Oxilift isn't left handling one type (checked against GIO in an isolated profile).
- In the report, everything after a hidden field is dropped, since a credential may contain `|` (test).
- The file-handler switch re-checks the system each time Settings is shown, not just when the page is built.

**Fifth review** (5 findings; all addressed)
- Oxilift's own folders (the versions folder and the app's metadata folder, which only ever hold files) are removed shallowly: their files and links go, any folder found inside stays, and the folder itself goes only if that leaves it empty. Nothing but ticked user data is ever deleted recursively, so no replacement can be swept away, whatever is ticked or whenever it appears (test covers a version unticked on its own).
- A failed enable restores only the lists that changed, so untouched lists (symlinks included) stay as they are; if a list can't be read beforehand, nothing is changed.
- The report takes everything from the first URL-like field to the end as one URL, so a credential containing `|` can't leave part of itself in a separate field (test).
- At shutdown the windows are hidden (and the display synced) before the config write, so quitting never waits with a window on screen, even with a dialog open; Ctrl+Q is a plain quit again.

**Sixth review** (6 findings; all addressed)
- If Oxilift's metadata or versions folder has become a link (or a file), removal removes that link and never follows it (test).
- Clearing Oxilift's own folders keeps items unticked in the plan, so a kept version unticked on its own survives (test).
- Those folders are sized as removal treats them (their files only), so a subfolder left behind isn't counted as freed.
- A failed handler enable puts a symlinked MIME list back as the same link (GIO replaces a link it writes through with a file).
- The report shows GitHub sources (owner, repo, tag, pattern) as they are and treats everything after the type of any other source as one URL, so no fragment of a credential is shown whatever it contains (tests, including a scheme-relative URL).
- Ctrl+Q also works from the Keyboard Shortcuts window, which isn't one of the app's windows. Not verified in the running app: the window didn't open under Xvfb.

**Seventh review**

- Removal stays with the open versions or metadata directory even if its path is replaced with a symlink. A file or link already in place of a directory counts toward the space freed when removed. Tests cover both replacements, the directory swap, and keeping the active AppImage and library entry when cleanup fails.
- A failed file-handler change restores the MIME symlink through a private temporary path. A test covers a link whose target matches the old temporary filename.
- Diagnostic reports retain GitHub repository names and URL origins. Regression cases cover credentials in tags, asset patterns, and raw URLs containing a pipe.
- The reviewer opened the Keyboard Shortcuts window under Xvfb and confirmed that Ctrl+Q quit the app while the window had focus.

**Release review fixes**

- Removal offers only real app-data directories outside shared roots and checks each directory's identity again before deleting it. Pruning confirms the retained image's checksum, and rollback rejects a changed retained image. A failed first install cleans up its desktop entry, icons, and launcher links.
- Library launch and *Run once* can start non-executable downloads after setting owner execute permission. Child processes started by the packaged app receive host paths. File associations use a persistent desktop entry, including Oxilift's own integrated AppImage entry.
- Library changes discard stale update candidates. Retry refreshes the update source before starting another job.
- CI checks the locked workspace on Rust 1.92. Packaging verifies the pinned linuxdeploy release, GTK plugin commit, and Type 2 runtime.
- The follow-up review covered directory replacement during cleanup, in-place imports through aliases, and pre-existing icons after a failed first install. Retries requested during an active check now wait for a new check, and removed apps' late errors are discarded. The AppImage preserves both standard XDG data directories when the host supplies neither.
- User-data cleanup stays anchored to the verified directory even if its staging name changes on disk. A failed install restores the desktop files, launcher links, and icons that integration changed. A regression test checks that an untouched icon keeps its hard link. *Update all* groups failed jobs into a single fresh check.

**Visual review fixes**

- Compact pages reserve space for actions. The Import review switches to a single column and keeps its Install button visible during scrolling. Library search bounds long queries and offers a way to clear its filters.
- GTK honors the desktop font size. Library headings use the muted foreground at full opacity, and completed import steps use verdigris glyphs on a tinted surface.
- Settings returns to the previous screen and focus when available. Enter launches the selected app in List and Grid. Grid cards offer explicit Details actions. The removal dialog exposes full paths through keyboard-accessible disclosures.
- The sidebar queue shows total bytes and speed on separate lines. Update failures carry a reason for localization and retain diagnostic details in history. Existing history entries still load.
- Xvfb checks covered 640, 920, and 1100 px, light and dark themes, a 16 pt font, long search and reset, return to Versions, Grid launch, Import review and scrolling, removal disclosure, and an Italian checksum failure. The Library heading reached 7.51:1 in dark and 6.66:1 in light. Live download rendering, Wayland, and Orca still need verification.

**Visual re-review fixes**

- Long names in Details leave room for Launch, Update, and More. At 920 px with Sans 16, the Library uses the rail and keeps view toggles, row actions, and window controls visible. The Status column measures its chips at the current font size.
- Import uses the 216 px sidebar at the default size. Xvfb checks confirmed two columns at 1100 px in English and Italian and a visible Install update action at 640 px.
- Updates keeps the versions and byte size together and hides side-by-side History when the page is too narrow. Legacy failed entries use localized reasons, with the original diagnostics retained in the history file. Xvfb checks covered both layouts and an Italian legacy checksum failure. A throttled HTTPS transfer kept versions, size, and speed readable at 920 px. A deliberate checksum mismatch discarded the payload and left the installed file intact.

**Full PR review fixes**

- The packaged manager's own staged update remains pending when Oxilift exits. Its AppImage release is deferred. This PR focuses on the native install and on updating other apps.
- Removal preserves a replaced retained version and leaves files intact if the library cannot save. Regression tests cover replacements before and after the removal review and a failed library write.
- Updates remove an obsolete PATH link after a successful app rename when it still points to Oxilift's launcher. Desktop entries preserve leading `env` assignments. Native installs write an absolute executable path, and the AppDir entry stays relocatable.
- Uninstall leaves unrecorded files in the versions directory and reports errors removing still-selected versions. The library records pending removals so a restart can recover an installation when its AppImage survives. Desktop entries also preserve attached `env` option values and allow install prefixes containing a literal percent sign.
- Recovery verifies the installed AppImage's SHA-256 and uses the stored app ID when restoring integration. The regression test covers a filename-derived ID after a collision. Desktop entries also preserve the `env -- -` form.

**Native PR validation**

- The native smoke test exercises desktop launch, AppImage handler discovery, and forwarding a file path containing spaces and a percent sign under Xvfb.
- The Rust dependency audit covers advisories, licenses, and sources. Upgrading gettext-rs makes the startup-only locale change explicit. The workflow audit checks pinned action references, read-only permissions, and checkout credential handling.

**Gemini PR review fixes**

- Update all includes verified downloads awaiting approval, including recovered jobs. Automatic checks still queue fresh downloads without approving them.
- Import updates the destination, adoption mode and space estimate after an apps folder change in Settings. It keeps the integration choices already made on the review screen.
- Removal includes an empty versions directory in required cleanup without showing an empty Previous versions group. Details labels retained versions by their recorded paths.
- Runtime extent calculations reject out-of-range AppImage offsets without wrapping. The startup error dialog closes its window, the development AppImage build uses the lockfile, and the versions sort passes Clippy on Rust 1.100.

**CodeScene follow-up**

- Update discovery and its disk cache live outside the GTK controller. The core owns the progress value shared by transfers and the UI, with per-job control and persisted history in separate modules.
- GitHub source validation is shared across formats. Delta and full downloads share the checksum learned from the control file. Install rollback returns the desktop artifacts that need restoring together with the save error.
- Discovery fixtures and transfer tests are grouped by behavior. Desktop entry lookups walk entries on demand, and regression tests still cover installed files, rollback, staged approval and delta fallback.

**Second Gemini review and UI pass**

- Desktop entries can't gain an `Exec` line from AppImage metadata: values lose control characters and a later duplicate key is dropped, across duplicate groups too. The fallback entry no longer interpolates the app name.
- Rollback accepts a kept copy whose filename-derived ID gained the hash prefix, after its SHA-256 matches; the app keeps its ID and name.
- Adding files after a finished import starts a fresh review instead of reopening the old result screen.
- Keyboard focus starts on the selected sidebar page and follows it when a shortcut changes pages; a library reload keeps focus on the same folder. *Available* says *Checking…* during a check. Dragging a file reads its size asynchronously. The compact sort button's accessible name is *Sort*.
- A failed update that would fail the same way again (no published checksum, wrong app or architecture, too large) offers *Check again* instead of *Retry*. *Update all* and automatic checks leave it alone until the publisher changes the release, so periodic checks no longer re-download it or add a failure to the history each time.
- The in-app updater chip reads *In-app*. A missing checksum explains that the download can't be verified. GitHub's hourly API limit is named instead of showing *answered 403*. README screenshots were retaken from the current app.

**First release**

- The README documents the one-line installer, the supported distributions, the runtime packages per distribution, going back to the previous release, and uninstalling (D45).
- `setup.sh` survives a truncated piped download, rejects non-glibc systems and glibc older than 2.39 before downloading, and names the missing runtime requirements. It honors `XDG_DATA_HOME`, writes the desktop entry as a regular file after each switch, and refreshes GTK's icon lookup. The release archive includes the license.
