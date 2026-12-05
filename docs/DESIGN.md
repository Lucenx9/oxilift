# Oxilift — Design spec

Implementation reference for the mockups in [`design/canvas`](../design/canvas).
Interactive canvas (owner access): https://claude.ai/artifact/VuhZXLG5fUE2bM26jHxAFv

Tokens: [`design/tokens/tokens.json`](../design/tokens/tokens.json) is the source of truth.
[`Theme.qml`](../design/tokens/Theme.qml) and [`oxilift.css`](../design/tokens/oxilift.css) mirror it for Qt/QML and GTK4.

## Principles

- **Native first.** System UI font, client-side headerbar with window controls on the right, follows the desktop's light/dark preference.
- **Dense, not cramped.** 44 px rows, 30 px controls, 13 px body text.
- **Copper means action.** `accent` fills primary buttons and marks updates. Verdigris (`success`) means *integrated* or *verified*. Nothing else is colored.
- **Honest states.** Every AppImage shows how it is managed and how (or whether) it can be updated. Unknown is shown as unknown, never hidden.

## Window & layout

| Width | Layout |
|---|---|
| ≥ 900 px | 216 px sidebar + content. Default window 1100 × 750. |
| < 900 px | Sidebar collapses to a 52 px icon rail; header actions become icon buttons; library drops Size, Source and Last used columns. |
| Minimum | 640 × 480. Details switches from two columns to one below 820 px. |

Headerbar: 52 px. Sidebar header holds the app mark, name and version.
Sidebar: Library · Updates (badge) · Import, then *Locations*, *Update sources*, storage meter, Settings.

## Screens

### 1. Library (`Main.dc.html`, `LibraryLight.dc.html`)
- Header: title + count, search (`Ctrl+K`), check for updates, **Add AppImage** (primary).
- Toolbar: segmented filter **All / Integrated / Updates / Unmanaged** with counts, sort menu, list/grid toggle.
- Banner when unmanaged AppImages exist (found in watched folders), with **Review** → filters to Unmanaged.
- List row (44 px): app tile 28 px · name + path (mono, ellipsized) · version · size · source · status · last used · Launch / More.
- Grid card: tile 40 px · name · version · size · status.
- Status: `Integrated` (verdigris dot) · `↑ <version>` (copper chip) · `Unmanaged` (dashed outline).
- Drag & drop anywhere in the window → full-content drop zone overlay (dashed copper border) showing file name and size.

### 2. Application details (`Details.dc.html`)
- Hero: 56 px icon, name, meta chips (version, arch, size, AppImage type/compression, integration state), **Launch**, **Update to x.y.z**, overflow menu.
- Tabs: Overview · Versions · Launch options · Files & data.
- Overview cards: Desktop integration (switches: menu entry, icon, URL scheme handler, add to PATH) · Launch arguments & environment · Update source (provider, channel, asset pattern, verification) · Versions & rollback (available, current, kept versions with **Roll back**) · File (location, SHA-256, App ID, data dir) · Remove.

### 3. Updates
- **Check now** sits in the header. Check status and time appear above the results at every window width.
- The first group shows updates the user can start, retry, or approve. Its bulk action counts the same apps. The first group gives way to check results when there are no jobs, including an explicit incomplete-check state.
- Update activity shows queued, downloading, paused, verifying, staged, and failed jobs with their available controls. Row metadata groups version change, size, and source. Downloads show progress, speed, and ETA when known.
- Check failures show the affected apps and cause. Missing files and unsupported sources offer **Change source…**. Temporary failures explain when to check again.
- **Not checked automatically** can be collapsed. Apps that update themselves have a short explanation. Apps without a source offer **Use GitHub** for a detected match or **Set source…**.
- History occupies the bottom of the same scroll area. Recent events are visible, with earlier events under a disclosure.

### 4. Import (`Import.dc.html`)
Steps: Choose file → Inspect → Review & integrate → Install.
- File card: name, version, size + compression, arch, App ID, categories, raw update info string.
- Security & compatibility checklist: valid AppImage type/runtime, arch + glibc match, checksum vs release, signature presence, sandbox note.
- If the App ID is already installed: banner explains it installs as an update and keeps the old version.
- Integration options (checkboxes), menu name, install location + **Change…**, move vs copy.
- Footer: disk usage and free space, **Cancel**, primary action label reflects the case (*Install* / *Install update*).

### 5. Settings
Settings opens in the main window. The sidebar lists Storage, Updates, Desktop integration, Appearance, Notifications, Advanced & diagnostics, and Legal with symbolic icons. The selected category fills a single column. Each preference row has its label and optional description on the left and its control on the right.

Search spans every category and groups matching rows by category. In a narrow window, **All categories** returns from the selected category to the category list.

### 6. States (`States.dc.html`)
- **Empty / first run**: outline mark, short explanation, *Choose file…* and *Adopt n from Downloads*.
- **Loading**: skeleton rows fading out, spinner + "Reading n of m".
- **Error**: inline error card (what failed, what is safe, expected vs got hash, Retry / View log) and dismissible warning row.
- **Remove**: dialog with itemized cleanup and total freed space in the destructive button.

## Interaction rules

- Every icon-only button has a tooltip and an accessible name.
- Focus ring: 2 px `accent.text` outside a 2 px window-colored gap.
- Destructive actions always confirm, and list exactly what is deleted. User data (e.g. vaults) is never deleted by default.
- An update never replaces a running app: it is staged and applied on quit.
- A failed checksum discards the download; the installed version stays.
- Keyboard: `Ctrl+K` search, `Ctrl+O` import, `Ctrl+U` check updates, `Enter` launch selected, `Delete` remove selected, `Ctrl+,` settings.

## Accessibility

- Text contrast ≥ 4.5:1 in both themes (`text.subtle` included).
- White text only on `accent` (#B35A24, ~6.5:1) and `danger.fill`. Never on `accent.text`.
- Status is never color-only: each chip has text or an icon.

## Icon

`assets/icons/oxilift.svg` (48 px and up, with verdigris corner) and `oxilift-small.svg` (16–32 px, no corner).
`oxilift-symbolic.svg` for panels and tray (`currentColor`).
Concept: a package (AppImage) whose lid is lifted (integration), in three copper tones from polished to oxidized.

## Toolkit mapping

| Component | Qt 6 / QML | GTK4 / libadwaita |
|---|---|---|
| Sidebar + content | `SplitView`, `ListView` sections | `AdwNavigationSplitView` |
| Library list | `ListView` + `DelegateChooser` | `GtkColumnView` |
| Grid view | `GridView` | `GtkGridView` |
| Preference row | `RowLayout` in `Pane` | `AdwSwitchRow`, `AdwComboRow`, `AdwActionRow` |
| Toast | `Popup` (bottom) | `AdwToastOverlay` |
| Drop zone | `DropArea` | `GtkDropTarget` |
| Dialog | `Dialog` | `AdwAlertDialog` |
