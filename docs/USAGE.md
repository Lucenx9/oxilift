# Using Oxilift

This guide covers the command line, update checks while Oxilift is closed, and
update source formats. To install Oxilift, see the
[installation guide](../README.md#installing).

## Command line

```sh
oxilift list
oxilift list --json
oxilift install ./app.AppImage
oxilift check --scheduled
oxilift update --all
oxilift rollback obsidian
oxilift remove obsidian
oxilift doctor
```

These commands use the desktop app’s library and work without a display.
`list --json` writes an array with `id`, `name`, `version` (or `null`) and
`path` for each installed app. It can run while the desktop app is open.

`install` takes one local AppImage, prints its library ID, and leaves the
original file in place. A relative apps folder resolves from your home directory.
Installation applies your integration defaults for new apps and keeps existing
settings when replacing an unambiguous match. Installing the same bytes again
succeeds without changing the existing installation. Close the desktop app
before installing from the command line.

Pass the AppImage file or a link to the file. Oxilift rejects paths that go
through one of its launchers because library updates can change those links.

`update --all` checks supported sources and applies available updates using the
configured checksum policy. An update for a running app is staged. Once the app
quits, open Oxilift or run `update --all` again to apply it. Releases that require
a file comparison are listed as **Release to check** and leave the installed
image in place. Apps without a supported source are reported and skipped.
When metered downloads are disabled, the command can still apply staged files.
It reports apps that need an unmetered connection and exits with status `1`
if any were deferred. Run it again on an unmetered connection.

`rollback APP` restores the most recently retained version and prints the app
ID. Use the ID from `list` or a unique app name or command name. Close the app
being rolled back before running the command.

`remove APP` moves the AppImage to Trash, deletes its older versions and menu
integration, and prints the app ID. It selects the app the same way as
`rollback`. Configuration and data folders stay in place; remove them from the
desktop app's review dialog. Close the app before removing it.

`doctor` checks configuration, installed files, launcher links, and local
runtime support. It works while the desktop app is open. FUSE and DwarFS
availability are informational.

Close the desktop app before running `update --all`, `rollback` or `remove`.
`oxilift --help` lists the commands. Use `--help` after a command for syntax.
The exit status is `0` on success, `1` on an operation failure, or `2` for invalid command arguments.
Diagnostics go to standard error.

## Checking for updates while Oxilift is closed

On a native installation with a systemd user manager, enable **Check while
Oxilift is closed** in **Settings → Updates**. The user timer follows **Check
automatically**, pauses on **Never**, and can catch up on a missed check when
you log back in. The service runs `oxilift check --scheduled` and exits when
the check finishes. The results appear in **Updates** when you open Oxilift.
**Settings → Notifications → Updates available** controls the desktop alert
for newly found releases.

The service checks the installed AppImages against their configured update
sources and defers on a metered connection if that option is enabled. You
can download or install from the Updates page or with `oxilift update --all`.

## Configuring update sources

Open the app’s **Details → Overview → Set source…**, or use **Set source…** in
**Updates**. Enter the publisher’s update string, GitHub repository or release
link, or one of these source formats.

| Source | Example |
|---|---|
| Latest stable release on Codeberg | `codeberg\|owner\|repo\|App-*.AppImage` |
| Latest release on GitLab.com | `gitlab\|group/subgroup/project\|App-*.AppImage` |
| Direct HTTPS download | `https\|https://example.org/downloads/App.AppImage` |
| Direct HTTPS download with a publisher’s SHA-256 file | `https\|https://example.org/download\|https://example.org/app.sha256` |

Release sources match `*` and `?` against asset filenames and prefer the
installed architecture. GitLab projects can be nested in subgroups. For a
direct download, you can also paste a bare HTTPS URL that ends in `.AppImage`.
A bare GitHub release or asset link follows the repository’s latest stable
release. Use the `https|` prefix to download from a fixed GitHub URL.

A configured checksum URL must serve a SHA-256 hash for the AppImage. A file
containing only the digest also works when the download URL has no filename.
For AppImages that rely on their filename for package identity, a server can
provide an AppImage filename in the download’s `Content-Disposition` header.
Without a checksum URL, the direct download appears under **Release to
check**. **Compare file** checks whether its bytes differ from the installed
AppImage. Installation still follows your checksum setting.
