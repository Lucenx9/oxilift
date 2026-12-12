# Oxilift — Design spec

Implementation reference for Oxilift’s screens, layouts and interactions.

Oxilift generates the GTK palette from [`design/tokens/tokens.json`](../design/tokens/tokens.json).
Component styles live in [`data/style.css`](../crates/oxilift-gtk/data/style.css).

## Principles

- **Native first.** System UI font, client-side headerbar with window controls on the right, follows the desktop's light/dark preference.
- **Dense, not cramped.** 44 px rows, 30 px controls, 13 px body text.
- **Copper means action.** `accent` fills primary buttons and marks updates. Verdigris (`success`) means *integrated* or *verified*. Nothing else is colored.
- **Honest states.** Every AppImage shows how it is managed and how (or whether) it can be updated. Unknown is shown as unknown, never hidden.

## Window & layout

| Width | Layout |
|---|---|
| ≥ 900 px | 216 px sidebar + content. Default window 1100 × 750. |
| < 980 px | Library hides Source and size and Last used columns. |
| < 900 px | Sidebar collapses to a 52 px icon rail. |
| < 820 px | Library moves version information under the app name. Details uses one column. |
| Minimum | 640 × 480. |

Headerbar: 52 px. The sidebar header holds the app mark, name and version. As space tightens, the Library switches the update check to an icon. At larger text sizes the add action can also switch to an icon. Both keep their tooltips and accessible names.
Sidebar: Library · Updates (badge) · Import, then *Locations*, *Update sources*, storage meter, Settings.

When Library filters or Details tabs overflow, a horizontal scrollbar stays visible below them.

## Screens

### 1. Library
- Header: **Check for updates** starts a check in Updates. **Add AppImage** opens the file chooser.
- Search (`Ctrl+K` or `Ctrl+F`), sorting, and the list/grid switch share a toolbar across window sizes. At the tightest text-scaled breakpoint, the search shortcut badge is hidden and the sort button shows an icon. Its tooltip names the current order. Filter counts respect the current search and location. The result count shows how many apps are visible within the selected location.
- The list/grid switch uses a raised surface and an accent icon for the selected view. High contrast gives the selection a solid outline. Keyboard focus has its own ring.
- **Files found in watched folders** applies **Ready to import** while preserving search and location. Empty results show a framed button for each active constraint. At large text sizes, the labels can wrap and the results area scrolls vertically to keep the toolbar and footer in view.
- The list shows name, version, source and size, status, last use, and actions. The grid shares the same version, status and actions and uses two columns in the narrow layout. The full path is available on the name tooltip.
- At the tightest text-scaled breakpoint, the list places status under the version to leave room for the name and action labels. The status has a tooltip and the missing-file warning can wrap. The grid uses one column whenever two cards would exceed the available width.
- A release available to install appears alongside the current version. **In app menu**, **Outside app menu**, and **Ready to import** describe management and integration. **File missing** appears beside the relevant integration state.
- Both views label **Launch** and **Details** explicitly. **Locate…** replaces **Launch** for a missing AppImage. Press Enter on its row to open the same file picker. Files outside Oxilift’s management offer **Import** and can still be launched.
- Drag & drop anywhere in the window → full-content drop zone with a dashed border in the current accent color. The current page shows blurred through a tinted overlay, with the action, file name and size on a solid panel in the center. High contrast uses an opaque overlay without blur. Long file names abbreviate in the middle.
- If an AppImage opened from another app or dropped into the window has no local path, a toast asks for a copy stored on this device. Local files in the same batch still open.

### 2. Application details
- Hero: 56 px icon, name, meta chips (version, arch, size, AppImage type/compression, integration state), **Launch**, **Update to x.y.z**, overflow menu. The menu aligns with the trailing edge of its button. File metadata stays on one line. The narrow layout also keeps the name to one line. Tooltips show the full text when it abbreviates.
- When the file is missing, **Locate AppImage…** opens the same picker as the Library. Selecting a file verifies it and reconnects the app in its new location. Cancellation leaves the app as it was. A failed check explains the problem and keeps the action available.
- If the focused button switches between **Launch** and **Locate AppImage…**, focus moves to the selected tab so Enter cannot trigger a different action.
- Tabs: Overview · Versions · Launch options · Files & data.
- Overview keeps desktop integration switches and the update source visible. A summary links to Versions when a previous file is available to restore and to Launch options when custom arguments or environment variables are set.
- Versions shows available, current, and kept versions with **Roll back**. On refresh, keyboard focus stays on the same kept file if it is still available. Files & data holds the path, SHA-256, app ID, data folders, installed files, and **Remove…**. The app’s **More actions** menu also offers **Remove…**.
- The update source editor keeps its input and action buttons visible as instructions and validation messages scroll. It accepts update strings for GitHub, Codeberg, GitLab, HTTPS and zsync, as well as a raw AppImage HTTPS URL. A GitHub repository or release link follows a unique matching AppImage on the repository's latest stable release.

### 3. Updates
- **Check now** sits in the header. Check status and time appear above the results at every window width. During a check, the button shows a spinner and changes its visible label to **Checking…** where space permits. The button keeps its width and keyboard focus, and repeated manual requests leave the current check running. Changing an update source from Updates can queue a fresh check.
- The first group shows updates the user can start, retry, or approve. Its bulk action counts the same apps. The first group gives way to check results when there are no jobs, including an explicit incomplete-check state.
- Update activity shows queued, downloading, paused, verifying, staged, and failed jobs with their available controls. Row metadata groups version change, size, and source. Downloads show progress, speed, and ETA when known.
- When a required SHA-256 checksum is unavailable, the activity row shows **Update blocked** and explains that the installed version stays in use. **Open release** opens the page for the detected GitHub release. When there is no release page, the row offers **Check again**. **Check now** can recheck all sources.
- Updates shows checksumless direct downloads and releases with incomparable version labels under **Release to check**, outside the available-updates count. **Compare file** downloads the AppImage on demand and compares its SHA-256 against the installed file. Matching bytes close it as already installed, while different bytes move it to available updates where the checksum policy still applies.
- Check failures show the affected apps and cause. Missing files and unsupported sources offer **Change source…**. Temporary failures explain when to check again.
- **Not checked automatically** can be collapsed. Apps that update themselves have a short explanation. **Set source…** stays available for apps with a missing or unsupported source. A GitHub suggestion shows the repository and release file alongside **Use GitHub**. Discovery first considers GitHub links in metainfo matched to the desktop entry, then searches repository names using the display name and, when supported by the installed filename, a shorter name.
- In the compact layout, source actions sit below their descriptions so the text has the full row width.
- History occupies the bottom of the same scroll area. It starts collapsed and opens inline to show recorded events, newest first. Current failures remain visible in Update activity or in the check results.
- **Clear history…** appears inside expanded history when there are recorded events. A confirmation explains that it permanently deletes those events and preserves installed apps and active updates.

### 4. Import
Steps: Choose file → Inspect → Review & integrate → Install.
- File card: name, version, size + compression, arch, App ID, categories, raw update info string.
- Security & compatibility checklist: valid AppImage type/runtime, arch + glibc match, checksum vs release, signature presence, sandbox note.
- If the App ID is already installed: banner explains it installs as an update and keeps the old version.
- Integration options (checkboxes), menu name, install location + **Change…**, move vs copy.
- After installation, **Show details** opens the current version, including after a rollback. A missing file disables **Launch**. Removing the app leaves only **Next file** or **Import another** on the result screen.
- Footer: disk usage and free space, **Cancel**, primary action label reflects the case (*Install* / *Install update*). Footer action labels can wrap at large text sizes, and the file card uses an icon with a tooltip for **Change file…** in the tight layout.

### 5. Settings
Settings opens in the main window. The sidebar lists Storage, Updates, Desktop integration, Appearance, Notifications, Advanced & diagnostics, and About Oxilift with symbolic icons. The selected category fills a single column. Each preference row has its label and optional description on the left and its control on the right.

In Updates, **Check while Oxilift is closed** sits below **Check automatically**. It is off by default and uses the selected interval on native installations with a systemd user manager. **Never** pauses it while retaining the switch setting. Unsupported installations and unavailable user managers leave the switch disabled with an explanation. Newly found releases appear in Updates after reopening. The desktop notification follows the **Updates available** preference.

About Oxilift shows the app version and toolkit details. **Copy version**, **Open website**, and **Star on GitHub** use the same framed controls as the **Legal** group. The website, repository, and privacy notice open in the browser. **View license** opens the bundled license. Search finds both legal rows by their labels or by **Legal**.

Appearance includes a Language dropdown. Auto follows the system language. Selecting a language updates the open window and keeps keyboard focus on the dropdown. Labels supplied by GTK, libadwaita and system dialogs follow the desktop language. Launched AppImages inherit the desktop locale.

Search spans every category and groups matching rows by category. In a narrow window, **All categories** returns from the selected category to the category list.

### 6. States
- **Empty / first run**: outline mark, short explanation, *Choose file…* and *Adopt n from Downloads*. The heading and button labels can wrap. At the tightest text-scaled breakpoint the mark hides to leave room for the actions.
- **Loading**: skeleton rows fading out, spinner + "Reading n of m".
- **Error**: inline error card (what failed, what is safe, expected vs got hash, Retry / View log) and dismissible warning row.
- **Remove**: dialog with itemized cleanup and an estimate of the space freed above the checklist.

## Interaction rules

- Every icon-only button has a tooltip and an accessible name.
- Focus ring: 2 px `accent.text` outside a 2 px window-colored gap.
- Destructive actions always confirm, and list exactly what is deleted. User data (e.g. vaults) is never deleted by default.
- An update never replaces a running app: it is staged and applied on quit.
- A failed checksum discards the download; the installed version stays.
- Keyboard: `Ctrl+K` search, `Ctrl+O` import, `Ctrl+U` check updates, `Enter` launch selected, `Delete` remove selected, `Ctrl+,` settings.

## Accessibility

- Text contrast ≥ 4.5:1 in both themes (`text.subtle` included).
- Use white button text on `accent` (#B35A24, 4.77:1) and `danger.fill`. Darken both fills on hover to keep white text above 4.5:1.
- Status is never color-only: each chip has text or an icon.

## Icon

The [hicolor theme](../crates/oxilift-gtk/data/icons/hicolor/) contains the full app icon (48 px and up, with verdigris corner), small PNGs (16–32 px, no corner), and the symbolic app icon for panels and tray (`currentColor`).
[`assets/icons/oxilift-small.svg`](../assets/icons/oxilift-small.svg) is the source for the small PNGs.
Concept: a package (AppImage) whose lid is lifted (integration), in three copper tones from polished to oxidized.

## Toolkit mapping

| Component | Qt 6 / QML | GTK4 / libadwaita |
|---|---|---|
| Sidebar + content | `SplitView`, `ListView` sections | `GtkBox` + `AdwBreakpoint` (see D12) |
| Library list | `ListView` + `DelegateChooser` | `GtkColumnView` |
| Grid view | `GridView` | `GtkGridView` |
| Preference row | `RowLayout` in `Pane` | `AdwSwitchRow`, `AdwComboRow`, `AdwActionRow` |
| Toast | `Popup` (bottom) | `AdwToastOverlay` |
| Drop zone | `DropArea` | `GtkDropTarget` |
| Dialog | `Dialog` | `AdwDialog` for forms, `AdwAlertDialog` for confirmations |
