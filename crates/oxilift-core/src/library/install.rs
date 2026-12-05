//! Placement, integration, and rollback of an install attempt.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::reviewed::Leftover;
use super::{AppRecord, InstallMode, InstallOptions, KeptVersion, Library, LibraryError, Result};
use crate::appimage::AppImageInfo;
use crate::{fsutil, integration, launcher};

pub(super) struct InstallTarget<'a> {
    pub id: &'a str,
    pub keep_previous_path: bool,
}

impl Library {
    /// Installs or replaces an AppImage and applies its desktop integration.
    pub fn install(&mut self, info: &AppImageInfo, opts: &InstallOptions) -> Result<&AppRecord> {
        let (current, ambiguous) = self.import_match(info);
        if ambiguous {
            return Err(LibraryError::Ambiguous(info.app_id.clone()));
        }
        let id = current.map_or_else(|| self.free_id(&info.app_id), |app| app.id.clone());
        self.install_as(
            info,
            opts,
            InstallTarget {
                id: &id,
                keep_previous_path: false,
            },
        )
    }

    /// Keep the previous image at its original path for launches outside the
    /// shared library lock, such as launchers invoked by the desktop shell.
    pub(crate) fn install_update(
        &mut self,
        id: &str,
        info: &AppImageInfo,
        keep_versions: u32,
    ) -> Result<()> {
        let (current, ambiguous) = self.import_match(info);
        if ambiguous || current.is_none_or(|app| app.id != id) {
            return Err(LibraryError::Changed(id.to_owned()));
        }
        let opts = InstallOptions {
            keep_versions: keep_versions.max(1),
            ..InstallOptions::default()
        };
        self.install_as(
            info,
            &opts,
            InstallTarget {
                id,
                keep_previous_path: true,
            },
        )
        .map(|_| ())
    }

    pub(super) fn install_as(
        &mut self,
        info: &AppImageInfo,
        opts: &InstallOptions,
        InstallTarget {
            id,
            keep_previous_path,
        }: InstallTarget<'_>,
    ) -> Result<&AppRecord> {
        self.check_source(&info.path, Some(id))?;
        let existing = self.apps.iter().position(|a| a.id == id);
        let old = existing.map(|i| self.apps[i].clone());
        let replaced = old.as_ref().filter(|o| o.path != info.path);
        if let Some(old) = replaced.filter(|o| launcher::is_running(&o.path)) {
            return Err(LibraryError::Running(old.name.clone()));
        }
        let kept = replaced
            .map(|old| self.keep_version(old, keep_previous_path))
            .transpose()?
            .flatten();
        let dest = self.install_destination(id, info, opts.mode);
        if let Err(error) = place(info, &dest, opts.mode) {
            restore_previous(replaced, kept.as_ref());
            return Err(error);
        }

        let mut record = AppRecord::from_info(
            id,
            info,
            dest.clone(),
            opts.settings
                .clone()
                .or_else(|| old.as_ref().map(|old| old.settings.clone()))
                .unwrap_or_default(),
        );
        if let Some(old) = &old {
            record.last_used = old.last_used;
            record.versions.clone_from(&old.versions);
            // The new current image can come from or reuse a kept path.
            let current_paths = [&info.path, &dest];
            record
                .versions
                .retain(|v| !current_paths.iter().any(|path| same_file(path, &v.path)));
        }
        if let Some(kept) = &kept {
            record.versions.insert(0, kept.clone());
        }
        let pruned = versions_to_prune(&mut record, opts.keep_versions);
        let idx = existing.unwrap_or(self.apps.len());
        if let Err(failure) = self.save_install(idx, &record, info) {
            rollback_placement(info, &dest, opts.mode);
            restore_previous(replaced, kept.as_ref());
            if let Some(before) = failure.desktop {
                before.restore(&self.paths, &record);
            }
            return Err(failure.error);
        }
        undo(
            integration::remove_obsolete_command(&self.paths, old.as_ref(), &record),
            "removing previous PATH command",
        );
        for version in pruned {
            undo(
                Leftover::remove_kept(&version.path, &version.sha256).map(|_| ()),
                "pruning a previous version",
            );
        }
        Ok(&self.apps[idx])
    }

    fn save_install(
        &mut self,
        idx: usize,
        record: &AppRecord,
        info: &AppImageInfo,
    ) -> std::result::Result<(), FailedSave> {
        let metadata = MetadataBackup::take(self.paths.app_meta_dir(&record.id))
            .map_err(LibraryError::io("saving app metadata"))
            .map_err(|error| FailedSave {
                error,
                desktop: None,
            })?;
        let mut desktop_before = None;
        let result = metadata
            .seed()
            .and_then(|()| {
                integration::store_metadata(
                    &self.paths,
                    &record.id,
                    info.desktop_entry.as_ref(),
                    info.icon.as_ref(),
                )
            })
            .map_err(LibraryError::io("saving app metadata"))
            .and_then(|()| {
                let backup = desktop_before.insert(
                    DesktopBackup::take(&self.paths, record)
                        .map_err(LibraryError::io("saving desktop integration"))?,
                );
                integration::apply_recording(&self.paths, record, |path| {
                    backup.changed.insert(path.to_owned());
                })
                .map_err(LibraryError::io(format!("integrating {}", record.name)))
            })
            .and_then(|()| self.save_record_at(idx, record.clone()));
        result.map_err(|error| {
            metadata.restore();
            FailedSave {
                error,
                desktop: desktop_before.map(Box::new),
            }
        })
    }

    fn save_record_at(&mut self, idx: usize, record: AppRecord) -> Result<()> {
        let previous = if idx < self.apps.len() {
            Some(std::mem::replace(&mut self.apps[idx], record))
        } else {
            self.apps.push(record);
            None
        };
        let result = self.save();
        if result.is_err() {
            if let Some(previous) = previous {
                self.apps[idx] = previous;
            } else {
                self.apps.pop();
            }
        }
        result
    }

    fn keep_version(&self, old: &AppRecord, keep_path: bool) -> Result<Option<KeptVersion>> {
        if !can_keep_previous(old, keep_path)? {
            return Ok(None);
        }
        let path = if keep_path || old.path.is_symlink() {
            old.path.clone()
        } else {
            let short = old.sha256.get(..12).unwrap_or(&old.sha256);
            let name = format!("{short}-{}", file_name(&old.path));
            let dest = free_name(&self.paths.versions_dir(&old.id), &old.path, &name);
            fsutil::move_file(&old.path, &dest)
                .map_err(LibraryError::io("keeping previous version"))?;
            dest
        };
        Ok(Some(KeptVersion {
            version: old.version.clone(),
            path,
            sha256: old.sha256.clone(),
            size: old.size,
            installed_at: old.installed_at,
        }))
    }

    /// Only the specified record may already own the source of a placement.
    pub(super) fn check_source(&self, path: &Path, owner: Option<&str>) -> Result<()> {
        let overlaps = self
            .apps
            .iter()
            .filter(|app| Some(app.id.as_str()) != owner)
            .any(|app| {
                std::iter::once(&app.path)
                    .chain(app.versions.iter().map(|v| &v.path))
                    .any(|managed| same_file(managed, path))
            });
        if overlaps {
            return Err(LibraryError::Changed(path.display().to_string()));
        }
        Ok(())
    }

    fn install_destination(&self, id: &str, info: &AppImageInfo, mode: InstallMode) -> PathBuf {
        if mode == InstallMode::InPlace {
            return info.path.clone();
        }
        let name = file_name(&info.path);
        let name = if info.path.starts_with(self.paths.versions_dir(id)) {
            name.split_once('-').map_or(name.as_str(), |(_, rest)| rest)
        } else {
            &name
        };
        free_name(&self.paths.apps_dir, &info.path, name)
    }
}

fn can_keep_previous(old: &AppRecord, keep_path: bool) -> Result<bool> {
    if keep_path {
        return match old.path.metadata() {
            Ok(meta) => Ok(meta.is_file()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(LibraryError::io("keeping previous version")(error)),
        };
    }
    match super::removal::verify_current_image(old, false) {
        Err(LibraryError::Changed(_)) => Ok(false),
        other => other,
    }
}

struct FailedSave {
    error: LibraryError,
    desktop: Option<Box<DesktopBackup>>,
}

struct DesktopBackup {
    originals: BTreeMap<PathBuf, SavedFile>,
    changed: BTreeSet<PathBuf>,
}

impl DesktopBackup {
    fn take(paths: &crate::paths::Paths, app: &AppRecord) -> io::Result<Self> {
        let originals = integration::desktop_artifacts(paths, app)
            .into_iter()
            .map(|path| SavedFile::read(&path).map(|file| (path, file)))
            .collect::<io::Result<_>>()?;
        Ok(Self {
            originals,
            changed: BTreeSet::new(),
        })
    }

    fn restore(mut self, paths: &crate::paths::Paths, app: &AppRecord) {
        let command = paths.bin_dir.join(app.command_name());
        let launcher = paths.launcher(&app.id);
        for path in self.changed {
            if let Some(original) = self.originals.remove(&path) {
                undo(original.restore(&path), "restoring previous integration");
            } else if path != command || integration::points_to(&path, &launcher) {
                undo(
                    fsutil::remove_file(&path),
                    "removing uncommitted integration",
                );
            }
        }
        integration::refresh_caches(paths);
    }
}

enum SavedFile {
    Regular(Vec<u8>, std::fs::Permissions),
    Symlink(PathBuf),
}

impl SavedFile {
    fn read(path: &Path) -> io::Result<Self> {
        let metadata = path.symlink_metadata()?;
        if metadata.is_file() {
            return Ok(Self::Regular(std::fs::read(path)?, metadata.permissions()));
        }
        if metadata.is_symlink() {
            return Ok(Self::Symlink(path.read_link()?));
        }
        Err(io::Error::other(format!(
            "{} is neither a file nor a symlink",
            path.display()
        )))
    }

    fn restore(self, path: &Path) -> io::Result<()> {
        match self {
            Self::Regular(bytes, permissions) => {
                fsutil::write_atomic_with_permissions(path, &bytes, Some(permissions))
            }
            Self::Symlink(target) => fsutil::symlink_atomic(&target, path),
        }
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || "app.AppImage".into(),
        |name| name.to_string_lossy().into_owned(),
    )
}

fn place(info: &AppImageInfo, dest: &Path, mode: InstallMode) -> Result<()> {
    if mode == InstallMode::Copy && dest != info.path {
        return place_copy(&info.path, dest).map_err(LibraryError::io(format!(
            "installing to {}",
            dest.display()
        )));
    }
    fsutil::set_executable(&info.path)
        .map_err(LibraryError::io("making the AppImage executable"))?;
    if mode == InstallMode::Move && dest != info.path {
        place_move(&info.path, dest).map_err(LibraryError::io(format!(
            "installing to {}",
            dest.display()
        )))?;
    }
    Ok(())
}

fn place_move(from: &Path, to: &Path) -> io::Result<()> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // A hard link never replaces an existing file, unlike rename: a file
    // that appeared at `to` since its name was chosen is left alone.
    match std::fs::hard_link(from, to) {
        Ok(()) => std::fs::remove_file(from).inspect_err(|_| {
            undo(std::fs::remove_file(to), "undoing placement");
        }),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(error),
        // Another filesystem, or one without hard links (FAT, some FUSE):
        // copy, which also never replaces an existing file.
        Err(_) => {
            place_copy(from, to)?;
            std::fs::remove_file(from).inspect_err(|_| {
                undo(std::fs::remove_file(to), "undoing copied placement");
            })
        }
    }
}

fn place_copy(from: &Path, to: &Path) -> io::Result<()> {
    let parent = to
        .parent()
        .ok_or_else(|| io::Error::other("no destination folder"))?;
    std::fs::create_dir_all(parent)?;
    let dir = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(parent)?;
    // Keep the staging path anchored even if someone can rename the directory
    // entry in the apps folder.
    let handle = std::fs::File::open(dir.path())?;
    let meta = handle.metadata()?;
    let has_private_mode = meta.is_dir() && meta.mode() & 0o777 == 0o700;
    if !has_private_mode || meta.uid() != std::fs::metadata("/proc/self")?.uid() {
        return Err(io::Error::other(
            "AppImage placement directory is not private",
        ));
    }
    let private = format!("/proc/self/fd/{}", handle.as_raw_fd());
    let mut image = std::fs::File::open(from)?;
    let mut temp = tempfile::NamedTempFile::new_in(private)?;
    io::copy(&mut image, temp.as_file_mut())?;
    let mut mode = image.metadata()?.permissions();
    mode.set_mode(mode.mode() | 0o755);
    temp.as_file().set_permissions(mode)?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(to).map_err(|error| error.error)?;
    Ok(())
}

fn rollback_placement(info: &AppImageInfo, dest: &Path, mode: InstallMode) {
    if dest != info.path {
        let result = match mode {
            InstallMode::Move => fsutil::move_file(dest, &info.path),
            InstallMode::Copy => fsutil::remove_file(dest),
            InstallMode::InPlace => return,
        };
        undo(result, "undoing AppImage placement");
    }
}

fn restore_previous(old: Option<&AppRecord>, kept: Option<&KeptVersion>) {
    if let Some((old, kept)) = old.zip(kept).filter(|(old, kept)| old.path != kept.path) {
        undo(
            fsutil::move_file(&kept.path, &old.path),
            "restoring previous AppImage",
        );
    }
}

fn versions_to_prune(record: &mut AppRecord, keep: u32) -> Vec<KeptVersion> {
    let mut pruned = Vec::new();
    let mut index = 0;
    record.versions.retain(|version| {
        index += 1;
        if index <= keep || launcher::is_running(&version.path) {
            true
        } else {
            pruned.push(version.clone());
            false
        }
    });
    pruned
}

struct MetadataBackup {
    path: PathBuf,
    backup: Option<tempfile::TempDir>,
}

impl MetadataBackup {
    fn take(path: PathBuf) -> io::Result<Self> {
        let backup = match std::fs::symlink_metadata(&path) {
            Ok(_) => {
                let parent = path
                    .parent()
                    .ok_or_else(|| io::Error::other("no metadata parent"))?;
                let dir = tempfile::tempdir_in(parent)?;
                std::fs::rename(&path, dir.path().join("previous"))?;
                Some(dir)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        Ok(Self { path, backup })
    }

    fn seed(&self) -> io::Result<()> {
        if let Some(backup) = &self.backup {
            std::fs::create_dir(&self.path)?;
            for entry in std::fs::read_dir(backup.path().join("previous"))? {
                let entry = entry?;
                std::fs::copy(entry.path(), self.path.join(entry.file_name()))?;
            }
        }
        Ok(())
    }

    fn restore(self) {
        undo(
            fsutil::remove_path(&self.path),
            "removing uncommitted metadata",
        );
        if let Some(backup) = self.backup {
            if let Err(error) = std::fs::rename(backup.path().join("previous"), &self.path) {
                tracing::warn!(%error, path = %backup.keep().display(), "could not restore previous metadata");
            }
        }
    }
}

fn undo(result: io::Result<()>, operation: &str) {
    if let Err(error) = result {
        tracing::warn!(%error, %operation, "could not finish filesystem cleanup");
    }
}

/// `dir/<file name of src>`, or `name (2).AppImage`… if taken by another file.
fn free_name(dir: &Path, src: &Path, name: &str) -> PathBuf {
    let candidate = dir.join(name);
    if candidate.symlink_metadata().is_err() || same_file(&candidate, src) {
        return candidate;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) => (s.to_owned(), format!(".{e}")),
        None => (name.to_owned(), String::new()),
    };
    (2..)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| p.symlink_metadata().is_err())
        .unwrap_or(candidate)
}

fn same_file(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{appimage, library::AppSettings, paths::Paths, testing::Fixture};

    #[test]
    fn install_rollback_keeps_a_replacement_path_command() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        let image = dir.path().join("Demo.AppImage");
        Fixture::app("org.example.Demo", "Demo", "1.0")
            .write_to(&image)
            .unwrap();
        let info = appimage::inspect(&image).unwrap();
        let mut settings = AppSettings::default();
        settings.integration.add_to_path = true;
        let record = AppRecord::from_info(&info.app_id, &info, image, settings);
        let mut backup = DesktopBackup::take(&paths, &record).unwrap();
        integration::apply_recording(&paths, &record, |path| {
            backup.changed.insert(path.to_owned());
        })
        .unwrap();

        let command = paths.bin_dir.join(record.command_name());
        assert_eq!(command.read_link().unwrap(), paths.launcher(&record.id));
        std::fs::remove_file(&command).unwrap();
        std::fs::write(&command, b"replacement command").unwrap();

        backup.restore(&paths, &record);

        assert_eq!(std::fs::read(command).unwrap(), b"replacement command");
    }
}
