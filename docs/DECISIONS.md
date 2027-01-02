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
filesystem magic there. It reads SquashFS with backhand. For DwarFS, the upstream
readers receive the same open file descriptor and the exact ELF offset. Oxilift
reads a size-limited directory index and selected files through memory-backed
descriptors. Each inspection has a shared deadline and a maximum number of reads.
Each helper has memory, CPU and output limits. It runs with the user's filesystem
and network permissions. Both default installation layouts include the readers. The Rust `dwarfs` 0.2.1 crate depends on an affected `lru` 0.14
release ([RustSec](https://rustsec.org/advisories/RUSTSEC-2026-0002.html)).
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

Locating a missing AppImage uses the recorded SHA-256, so a renamed file
still matches even if its package has no desktop ID. The library keeps the
selected file in place and updates the existing record and stable launcher.
If the selection is a symlink, the library records that link so later removal
leaves its target in place.
If the recorded path has a symlink loop, locating, removal, rollback and
update checks treat it as missing. Locating leaves the old link untouched.
It adds owner execute permission to the verified file if needed. Settings and
kept versions retain their original records. The update receipt
also covers this path change if Oxilift exits between switching the launcher
and saving the library. Recovery restores only the launcher.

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

## D12 — Window layout: Box + AdwBreakpoint, not AdwNavigationSplitView
The design has a fixed 216 px sidebar that collapses to a 52 px icon rail below
900 px. A horizontal box uses an `AdwBreakpoint` (`max-width: 900sp`) to swap
the sidebar and rail while keeping navigation visible beside the content.
`AdwNavigationSplitView` collapses to a page stack with a back button.

## D13 — App id and icons
Application id `io.github.lucenx9.Oxilift`. Keep the shipping icons under
`crates/oxilift-gtk/data/icons/hicolor/` so the GTK app and installer share one
copy. The app adds `data/icons` to its search path in a checkout, and the
installer copies that tree into `share/icons`. The
Updates (arrow up) and Import (arrow into tray) glyphs ship as
`oxilift-updates-symbolic` / `oxilift-import-symbolic`, because Adwaita's
`software-update-available-symbolic` reads as a second gear next to Settings.

## D14 — Theme from tokens, styles from one stylesheet
`design/tokens/tokens.json` is compiled into the binary; `theme::palette_css`
generates `@define-color ox_*` for the active scheme, overrides libadwaita's named
colors (and the `--accent-*` CSS variables on libadwaita ≥ 1.6) with copper, and is
reloaded when the system scheme changes. Component styles live in
`crates/oxilift-gtk/data/style.css`. Dev helpers: `OXILIFT_STYLE=<file>` loads a
stylesheet from disk instead of the embedded one; `OXILIFT_DUMP_CSS=<file>` writes
the generated palette.

## D15 — Styling on top of libadwaita
ColumnView row height is set on the cell (`44px`), and the list's side margins on
the ColumnView itself (margins on rows overflow the header). libadwaita draws
labels on buttons bold and pads text buttons to ~34 px. The stylesheet uses
weight 500 for buttons and tabs and 400 for filter chips. Tabs keep the same weight
when selected so their labels stay in place. Text buttons use less vertical padding
to reach the design's 30 px. Run screenshots with `GTK_THEME` unset. An empty value
makes GTK load its fallback theme.

## D16 — CodeScene: accepted "string-heavy arguments" in `widgets`
`widgets.rs` wraps GTK label/button construction (`label(text, css_classes)`);
string arguments are the domain, same reasoning as D6. The same applies to
`cards.rs` (card titles, captions, status lines), shared by Details and
Import since Milestone 5.

## D20 — Verify downloads before changing the library

The updater streams into a private directory under the library's apps folder.
A checksum mismatch or cancellation discards the temporary file. The updater
moves a verified image into staging if the current app is running and checks
again every three seconds or on request. The library still owns installation
and rollback. The updater records the result in atomic, bounded JSON history.

## D21 — Try zsync reconstruction before a full download

For the legacy MD4 control format, the updater uses a rolling checksum to find
reusable blocks in the installed file. It coalesces adjacent missing blocks and
sends one HTTP Range request per span. It falls back to a full download when
there are more than 256 spans, or when multiple spans reuse less than 5% of the
image, to avoid excessive requests for little bandwidth savings. It verifies
the reconstructed SHA-1 and any published asset checksum before installation.
Errors discard the partial image and restart with a full download. History
counts payload bytes received during both attempts and marks successful delta
transfers.

## D17 — List and grid activation launch the selected app

Enter and double-click launch the selected app in both Library views.
Managed grid cards have a separate, focusable Details button.

## D18 — Details page owns per-app changes
The details page calls the backend directly for integration switches, launch
options, update-source overrides and rollback, then asks the window to reload the
library. Switches save on toggle and snap back with a toast if saving fails; the
page re-renders only when what it shows changed, so keyboard focus stays put.
Removal goes through one dialog (`remove_dialog`) shared by the page and the
library's Delete key.

## D19 — Launch options as text
Arguments are edited as one shell-like line (quotes group words, backslash
escapes; nothing is expanded) and the environment as `KEY=value` lines; both
round-trip losslessly (`details/launch.rs` tests).
## D22 — Bound update transport and prefer published content identity

All update requests and redirects use HTTPS. Unit tests can use HTTP on
loopback. Update downloads share a 16 GiB output limit and a 60-second
read inactivity timeout. Full AppImage downloads and file comparisons require
HTTP 200. A 206 response can contain enough metadata to pass inspection while
its content length describes only a fragment. Release API JSON is capped at
8 MiB. Only GitHub API requests use the configured GitHub token. Full retries
verify any whole-file digest already read from the zsync header. Release
discovery prefers the installed architecture and compares available content
digests before version labels. A relative zsync `URL:` resolves against the
configured control file URL, as in zsync2, because GitHub redirects release
assets to storage paths that cannot serve sibling files.

When release metadata and the download URL supply no AppImage filename, a
valid filename from the HTTP response preserves the fallback package identity
for images without embedded metadata. Inspection still verifies the package
identity and architecture before installation.

## D23 — Bind updates to the installed image and commit before pruning

Discovery records the installed SHA-256 and effective source. Apply checks
both, the current file, and the self-updater flag under the library mutex.
Managed launches hold that mutex through process spawn. Updates retain the
previous image at its original path for external launches. The library
restores placement and integration on a save failure and prunes older,
inactive versions only after the new record is saved.

Before placing an updater download, the library writes a per-app pending update
record with the versions selected for pruning (legacy global receipts remain
recoverable on open). The updater stages its verified source before placement.
If the process stops before `library.json` is saved, the library restores the
saved app's metadata and integration on open, and the updater can resume from
staging. Recovery uses the installed path and digest to choose the saved
version. An integration error leaves that app's recovery record in place for
another attempt while the library opens and other apps remain unaffected;
removing, rolling back, or reinstalling the app clears its stale record. If the
new record was saved, recovery removes the obsolete PATH link and prunes
verified, inactive versions. A version that started running before cleanup stays
tracked.

## D24 — Track verified bytes and enforce the checksum policy at apply

Transfers and staged files live in private state directories. Downloads
record their computed SHA-256 and the published checksum they verified.
Apply rehashes the staged bytes and requires a verified published SHA-256
when the live policy calls for it. It also checks the inspected ELF
architecture against the installed record.

## D25 — Persist verified jobs before applying an update

A private staging record stores the installed and downloaded identities,
transfer totals and explicit approval. Startup recovers the job, rechecks
the image and removes abandoned partial transfers. The default policy emits
an approval state before installation. Metered connections leave new jobs
queued when metered downloads are disabled. The caller supplies the Tokio
handle, so the updater can be constructed on the GTK thread.

## D26 — One import path, re-checked at install
Add, drop, open-with and Adopt all go through the four import steps; several
files queue up and are reviewed one at a time. Review reads the file in a
worker (never runs it) together with the installed app that has the same id,
so the GTK thread never locks the library. Install inspects the file again
and refuses if its SHA-256 differs from the one shown on the review screen.
A file already in the apps folder (usually an adopted one) is managed where
it is; anything else is moved or copied there.

## D27 — Import checklist: what we can know offline
The checklist reports format, architecture and glibc against this machine
(`host::Host`, glibc from `getconf GNU_LIBC_VERSION`), signature presence,
self-updating and the sandbox note. An architecture mismatch blocks the
install; a newer glibc only warns, since the byte scan (D3) can overstate it.
The design's "SHA-256 matches the GitHub release" needs a network lookup at
import time; we show the digest for the user to compare instead, and the
update engine verifies published checksums for updates (D24).

## D28 — Install location is the apps folder
The core installs into one apps folder (D7), so the review screen's
*Change…* opens Settings, where the folder is set (Milestone 7), instead of
choosing a per-install folder.

## D29 — Install the reviewed bytes, not the path
Re-inspecting the path at install time (D26) still left a window: the file
could change between that check and the copy, or be a symlink retargeted.
`library::stage` copies the file (following a symlink) into a private 0700
folder and checks the copy's SHA-256 against the review, without holding the
library lock; `Library::install_reviewed` then installs that copy under the
lock. It refuses when the installed app's SHA-256 differs from the one the
review compared against, and changes only what the review shows
(integration, menu name), so edits made in Details meanwhile survive.
Replacing an app keeps the previous file at its original path for rollback
if it can be verified against the recorded SHA-256. A changed file or one
without read permission is left in place and does not take a slot from an
older rollback version. After a Move, the user's original is deleted only
if it is still the same inode and still holds the reviewed bytes, and only
after the lock is released.

The review records the installed app as it saw it (file SHA-256, integration,
menu name); any difference at install time means *review again*. A removal
plan is checked against the app's SHA-256 the same way.

Not covered: a file already in the apps folder is managed in place, so a
rewrite of it between staging and install isn't caught.

## D30 — Updates UI: persisted finds, no restart button
The last check's results (found updates and errors) are saved next to its
time and reloaded at start, dropping apps whose file or source changed: a
restart shouldn't look "up to date", and re-checking just to redraw spends
GitHub's 60 anonymous requests an hour. Job states aren't saved beyond what
the engine persists (D25); history records app ids and shows current names.
The optional systemd user timer runs a one-shot discovery command using a
read-only library snapshot. A separate discovery lock coordinates it with
GTK without holding the library writer lock during network I/O. The command
publishes a separate atomic report. A temporary network error preserves releases
to compare from the latest results, including the desktop cache when it has
already consumed the report. GTK revalidates the report against the current
installation and merges it through the existing Updates state so comparisons,
job state, and permanent failures still belong to the desktop cache. The units
are written in the user manager's persistent config directory and use Oxilift's
XDG paths for discovery. The service calls the stable launcher across upgrades
and exits after discovery. Activation follows the configured interval. Calendar checks
use UTC windows so an earlier check's completion time cannot skip a whole
interval at the next firing.
The design's *Restart app* for a staged update isn't offered: Oxilift doesn't
stop other apps, so the row says the update applies when the app quits.
*Set source…* opens the app's Details, where the source is edited.

## D31 — Settings apply at once, as their own screen
Settings opens in the main window with its own category list and one preference
column. Each control writes the config through the sequenced writer. The window
applies theme and density changes, sends update options to the updater, and
reloads the library when folders change.
Changing the apps folder affects new installs only; installed apps stay
where they are, so nothing is moved behind the user's back.

## D32 — Notify only when the window isn't watched
Desktop notifications go out only when the window doesn't have focus; with
focus, the same message is a toast (or just the badge, for found updates).
*Updates available* fires for a new version or a changed published checksum
of the same type. This lets a check report new content under a reused or
absent version label without repeating an unchanged offer. Failed updates
are always announced (the design's "Errors and failed checksums · Always on").
The background service uses the same offer comparison and notification
preference. When a desktop notification service is available, it sends one
summary for new offers while Oxilift is closed. When GTK opens during discovery,
the report hands over those offers so the normal foreground policy applies.
If desktop delivery fails, the report keeps the pending offers across checks
while they remain available. Background delivery and GTK import use the same
discovery lock so only one consumes a pending alert.

## D33 — *New AppImages* applies to opened and dropped files
*Ask every time* goes through the review (D26). *Integrate automatically*
installs with the default integration, but sends a file to the review when
it can't be installed as is (wrong architecture, the same file is already
installed, an error). *Run once* starts the file without adding it.
*Add AppImage* and *Adopt* are explicit imports and always show the review.


## D34 — AppImage build for development and CI

The initial PR targets the native install. The AppImage build remains
available for development and CI. A packaged Oxilift instance cannot
apply its own staged update after quitting, so its release is deferred.
`build-aux/appimage.sh` installs into an AppDir with the same
`install.sh` used for a plain install, then runs linuxdeploy with its GTK
plugin (GTK 4 mode), which bundles GTK, libadwaita and their loaders and
schemas. CI builds on Ubuntu 24.04, the oldest base with libadwaita 1.5, so
the AppImage needs glibc 2.39 or newer. The embedded update information
(`gh-releases-zsync|Lucenx9|oxilift|latest|…`) allows external
AppImage updaters to use zsync. The build script pins linuxdeploy
and the Type 2 runtime to releases and the GTK plugin to a commit. It
verifies download and cache SHA-256 checksums before using them.

## D35 — gettext without a Rust-aware xgettext
`xgettext` before 0.24 has no Rust mode. Its C lexer reads Rust well enough
once lifetimes (`'a`, `'static`) are blanked, which `update-pot.sh` does on
copies that keep line numbers. Keywords: `gettext`, `fill` (format with `{}`
filled in order, so translations keep placeholder order), `plural`/`ngettext`,
`n_` (marks strings in tables that are translated later) and `pgettext`
(context, where one English word needs two translations, e.g. a filter
"Unmanaged" vs a status "Unmanaged"). Core error messages stay English
(`thiserror`); the UI maps the error kinds people act on to translatable
text (`widgets::error_text`, `widgets::update_failure_text`,
`check_message::check_error_text`).

## D36 — The header's search field can shrink
The original 260 px search field, the window controls and *Add AppImage*
needed 742 px in the Library header, so between 900 px (where the compact
layout starts) and about 960 px the window couldn't fit its content, and
longer languages overflowed even at 1100 px. The field now has a 160 px
minimum and grows to its natural ≈ 260 px when there is room.

## D37 — At least one previous version is kept
An update keeps the version it replaces at its old path, so a launch the
desktop started just before the update (outside the library lock) still
finds its file. *Previous versions to keep* therefore starts at 1; a config
with 0 is treated as 1.

Reinstalling a release can leave several kept paths for the same SHA-256.
Rollback tries another recorded copy when it cannot read or verify the
preferred copy, so a missing or replaced file does not hide an intact copy.

## D38 — The AppImage's GTK launch hook is trimmed
linuxdeploy's GTK plugin writes `GDK_BACKEND=x11` (a workaround for older
GTK on Wayland) and `GTK_THEME=Adwaita:<variant>` into the launch hook. The
first stops Oxilift opening on Wayland-only sessions; the second overrides
libadwaita, which handles light, dark and the app's own theme setting.
`appimage.sh` deploys with the plugin, removes both lines, then packages.

## D39 — Removal holds open Oxilift's per-app folders

Removal opens each versions or metadata folder with `O_NOFOLLOW` and uses
the open directory to inspect and unlink its immediate entries. Linux
directory descriptors keep those operations tied to the opened folder
if its pathname changes. The implementation uses `rustix`, already
present in the lockfile through `tempfile`. Cleanup runs before deletion
of the current AppImage so a cleanup error leaves the executable in place.

## D40 — Diagnostic reports summarize update sources

Reports include the update source type and a validated repository, GitLab
project path or HTTP(S) origin. Release tags and asset patterns can contain arbitrary
text, and URL paths can contain credentials. Reports omit those fields,
along with URL user info, queries, and fragments.

## D41 — Launching an unmanaged AppImage in place

Launching from the Library or through *Run once* checks the AppImage
header and adds owner execute permission when needed.
Keeping the original path preserves support for portable data stored
next to the AppImage. When Oxilift runs from an AppImage, child processes
inherit the host paths and any environment overrides configured for the
child. Oxilift filters its own bundle paths from the inherited environment.

## D42 — GTK font scaling and compact review layouts

GTK text sizes use rem units calibrated to the design tokens at 10 pt.
The visible page determines the window's size requirements. The Import
review uses a single column when its content area is 720 px wide or less
and keeps its actions below the scroll area.

The window switches to compact controls earlier when the desktop font
exceeds 10 pt. The Updates page measures its own content area before
showing the side-by-side history. The versions and download size wrap
as one label with the target version in bold.

## D43 — Record pending removal before deleting files

Removal saves the record as pending before deleting anything. The current
AppImage is deleted last. If removal fails or Oxilift is interrupted, it
restores desktop integration when the image is still present. If recovery
fails, the record stays pending for the next startup. A recorded
older version is eligible for deletion only while its SHA-256 matches.
The versions directory is removed only when empty, so unrecorded files
stay in place.

## D44 — Validate the native install on every PR

The Ubuntu CI smoke test installs Oxilift into a temporary prefix containing
spaces and a percent sign. It starts the real GTK application through GIO,
checks AppImage Open With registration, and verifies that the desktop entry
forwards a complete file path. The development AppImage job is available
through manual dispatch while the packaged release is deferred.

CI uses cargo-deny for advisories, licenses, and dependency sources, and
zizmor for workflow analysis. The GitHub Actions references are pinned to
commits, checkout credentials are kept out of the worktree, and the token
has read-only repository access. Oxilift sets its gettext locale on the
main thread before starting GTK or Tokio.

The Updates page displays the last check time. The Details source card
shows the provider, channel, asset pattern and verification for that app.

## D45 — One-line installer and menu integration

The README installs with `curl … | sh`. `setup.sh` runs from a `main`
function called inside braces on its last line, so a truncated download
defines nothing and runs nothing. Before downloading, it requires glibc at the floor in
`glibc_floor`; `release.sh` fails if the binary needs a newer one. When the
new binary cannot start because libraries are missing, a run from a terminal
on Debian, Ubuntu, Fedora, Arch or openSUSE offers to run its package manager
and retries; a non-root user also needs `sudo`. No `--update` run offers it,
whether the app or a terminal starts it. Those runs, runs without a terminal
or `sudo`, and too-old libraries get the message that names the GTK and
libadwaita floors and the package command. The installer names a
command only when that package manager is installed, so systems without it,
such as Fedora Silverblue without `dnf`, and unknown distributions get the
floors alone.
A rerun reports "up to date" only after the active binary starts and the
release's app icon and metainfo are present. If either asset is missing
from the active release, the installer can restore it from the published
archive for that version.

Icons and metainfo are links into the active release. The desktop entry is
a regular file staged before `current` switches and renamed into place after
it, so a folder that cannot take it stops the run before the switch. Menus that watch
`applications/` skip a link created before its target exists and see no
event when only a link's target changes. Its `Exec` stays on the stable
launcher. For the default prefix, desktop integration goes to
`$XDG_DATA_HOME`, matching where the app integrates AppImages. Source installs
into the default prefix use the same directory for desktop integration. After
integration changes, the installer and the app touch the user's `hicolor`
folder so GTK rescans icons. Oxilift sets its program name to the app ID, so
the X11 window class matches `StartupWMClass`.

The release archive carries Oxilift's license and, under
`share/licenses/oxilift/crates/`, the license files of every linked crate.
`build-aux/third-party-licenses.py` collects them, nested ones included. For a
crate that ships none it uses the upstream copy in `build-aux/licenses/<crate>/`,
and it fails only when neither exists.

## D46 — Compare incomparable checksumless releases on demand

When a release publishes a SHA-256 or SHA-1 digest, discovery compares content
identity first and ignores differing version label formats. When no digest is
published, matching version/tag labels are treated as up to date. Matching
ignores a leading `v` and normalizes equivalent numeric versions. Filename
fallbacks keep conventional `alpha`, `beta`, and `rc` suffixes so an
architecture suffix can be discarded without collapsing a prerelease into
its stable version. If the labels differ and are not both structured numeric
versions (for example a commit hash like `e99485e` against tag `v1.1.0`, or a
missing version), discovery returns `NeedsVerification` instead of claiming an
available update.

Automatic checks never download full AppImages to resolve that ambiguity. The
UI lists those items under **Release to check** outside available-update counts
(and reclassifies legacy cached entries on load) and offers **Compare file**,
which obeys the metered-connection setting, requires a complete `200 OK`
response, streams the release asset into a SHA-256 hash without writing to
disk, and re-validates the installed image before committing the outcome.
Matching bytes dismiss the release as already installed; different bytes
promote it to available updates without treating the downloaded hash as a
published checksum, so the live checksum policy still governs installation.
GitHub comparisons download the asset by its ID so the compared bytes match
the asset seen at discovery. Comparison results are cached across checks only
when the release carries an immutable asset identifier, so replacing an asset
under the same tag and length invalidates the cached decision. Retrying an
update after a new check repeats the comparison if no cached result applies.

A direct HTTPS URL can serve different releases under the same filename.
Discovery uses the optional configured SHA-256 file as content identity.
Without it, the candidate always needs an on-demand comparison because the
URL cannot supply a reliable version label.

## D47 — Scriptable access to the desktop library

The installed `oxilift` executable handles terminal commands before starting
GTK. Desktop launchers and file associations still invoke the same binary.
`list` reads the last saved library snapshot without acquiring the writer
lock or running recovery. The atomic library save gives it a complete snapshot
even when the desktop app is saving a change.

`install` takes the same exclusive writer lock as the desktop app. The desktop
app holds it for the session because it keeps the library in memory. Terminal
installs open the selected file under that lock before recovery, which can
prune versions. Recovery and retention compare file identities while the import
inspects and stages from the open file. Retained versions use their original
filename for inspection and staging so an archive prefix cannot change a
filename-based package ID. For renamed files, the recorded file identity and
digest must match before the CLI can reuse a filename-based identity. The
library saves the original name if the installed filename yields a different
name or archiving renames the file. This covers counters that truncate the
stem. Without a saved name, only counters starting at ` (2)` may differ and
an unreadable desktop file's basename alone cannot distinguish a rename from
an explicit replacement, so that case requires graphical review.
The staged copy becomes current and the original leaves the retention list
with its file intact. The new record remembers the original file's device,
inode, size and modification time so repeating the command can identify it
even through an alias. Matching by this stamp can only confirm a no-op
when both files match the recorded digest. If another package matches the
filename or shares the stamp and digest, the CLI requires graphical review.
Paths through Oxilift launchers are rejected before recovery, which can remove
or retarget links used by the selected path.
Relative apps folders resolve from the user's home so scripts and the desktop
app use the same location regardless of their working directories.

`update --all` is an explicit request to apply available updates, including
verified staged jobs from a prior run. It uses the desktop updater, observes
the checksum policy, and returns after staging downloads for running apps.
Recovery applies local staged files before discovery, so the metered setting
only blocks network work and stale staged entries can be checked again.
It leaves releases that need an explicit file comparison (D46) for review.
`rollback` selects the most recently retained version, then delegates digest
checks and placement to the library. `remove` uses the library's removal
plan with user data unselected: the terminal cannot show those folders for
review, and it never falls back to permanent deletion when Trash is
unavailable. `doctor` checks the saved snapshot and system capabilities without locking the library or running recovery.

## D48 — Let package managers update packaged installations

The release archive, Debian package and RPM share the Ubuntu 24.04 build
and desktop assets. The two packages install into `/usr` and include the
verified DwarFS readers. Nix builds the same workspace from the tagged source
and uses the DwarFS tools from its locked Nixpkgs input. The systemd user
timer runs the Nix wrapper so scheduled checks get the package environment.
It keeps the profile launcher path when available so upgrades preserve the timer.

APT verifies the signed repository index and DNF verifies the repository
metadata and RPM. The release workflow publishes their packages on GitHub
Pages and advances Nix's `stable` branch to the published tag. Package
managers own the installed files and apply upgrades according to user
configuration. Each Pages deployment records when replaced package URLs can
expire and serves them for at least a week after their indexes are replaced.
This keeps cached indexes usable across successive deployments. The
`setup.sh` updater continues to use its release archive and one-entry checksum manifest.

CI checks signed repository upgrades from an older package version on Ubuntu,
Debian and Fedora, checks preserved user state and launches the installed
desktop entry. Nix CI builds the flake and installs it into a temporary profile.
