//! Placement, integration, and rollback of an install attempt.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::pending_update::{InstallCleanup, PendingUpdate};
use super::reviewed::FileId;
use super::{AppRecord, InstallMode, InstallOptions, KeptVersion, Library, LibraryError, Result};
use crate::appimage::AppImageInfo;
use crate::{fsutil, integration, launcher};

pub(super) struct InstallTarget<'a> {
    pub id: &'a str,
    pub previous: PreviousVersion,
    pub source: VersionSource<'a>,
}

#[derive(Clone, Copy)]
pub(super) enum VersionSource<'a> {
    Path(&'a Path),
    File(FileId),
}

impl VersionSource<'_> {
    fn file_id(self) -> Option<FileId> {
        match self {
            Self::Path(_) => None,
            Self::File(id) => Some(id),
        }
    }

    fn matches(&self, path: &Path) -> bool {
        match self {
            Self::Path(source) => same_file(source, path),
            Self::File(source) => source.matches(path),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PreviousVersion {
    Archive,
    VerifyAndKeep,
    KeepVerified,
    Rollback,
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
                previous: PreviousVersion::Archive,
                source: VersionSource::Path(&info.path),
            },
        )
    }

    /// Keep the previous image at its original path for launches outside the
    /// shared library lock, such as launchers invoked by the desktop shell.
    /// The update engine checks the installed digest before calling this.
    pub(crate) fn install_update(
        &mut self,
        id: &str,
        info: &AppImageInfo,
        keep_versions: u32,
    ) -> Result<()> {
        self.recover_update_for(id)?;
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
                previous: PreviousVersion::KeepVerified,
                source: VersionSource::Path(&info.path),
            },
        )
        .map(|_| ())
    }

    pub(super) fn install_as(
        &mut self,
        info: &AppImageInfo,
        opts: &InstallOptions,
        target: InstallTarget<'_>,
    ) -> Result<&AppRecord> {
        let InstallTarget { id, previous, .. } = target;
        self.check_source(&info.path, Some(id))?;
        let old_record = self.get(id).cloned();
        let old = old_record.as_ref();
        let replaced = old.filter(|o| !same_file(&o.path, &info.path));
        let kept = self.keep_replaced(replaced, previous, &info.sha256)?;
        let dest = self
            .install_destination(id, info, opts.mode)
            .inspect_err(|_| restore_previous(replaced, kept.as_ref()))?;
        let mut record = AppRecord::from_info(
            id,
            info,
            dest.clone(),
            opts.settings
                .clone()
                .or_else(|| old.map(|old| old.settings.clone()))
                .unwrap_or_default(),
        );
        inherit_versions(&mut record, old, kept.as_ref(), target.source);
        let mut pruned = versions_to_prune(&mut record, opts.keep_versions);
        let source = match previous {
            PreviousVersion::KeepVerified => Some(info.path.as_path()),
            PreviousVersion::Rollback => Some(rollback_source(old, &info.path, &dest, &mut pruned)),
            _ => None,
        };
        let cleanup = InstallCleanup::new(&record, &pruned, target.source.file_id());
        let pending = old
            .zip(source)
            .map(|(old, source)| PendingUpdate::begin(&self.paths, old, source, cleanup))
            .transpose()?;
        let placement = match (previous, old) {
            (PreviousVersion::KeepVerified, Some(app)) => {
                Placement::apply_update(info, &dest, &app.path)
            }
            (PreviousVersion::Rollback, _) => Placement::apply_rollback(info, &dest),
            _ => Placement::apply(info, &dest, opts.mode),
        }
        .inspect_err(|_| {
            restore_previous(replaced, kept.as_ref());
            if let Some(update) = &pending {
                update.finish(&self.paths);
            }
        })?;
        let idx = match self.save_install(&record, info, pending.as_ref()) {
            Ok(idx) => idx,
            Err(failure) => {
                placement.rollback(info, &dest);
                restore_previous(replaced, kept.as_ref());
                let error = failure.restore_integration(&self.paths, &record);
                if let Some(update) = &pending {
                    update.finish_after_error(&self.paths);
                }
                return Err(error);
            }
        };
        placement.finish();
        if pending.is_none() {
            PendingUpdate::clear_for(&self.paths, id);
        }
        self.finish_install(old, cleanup, pending);
        Ok(&self.apps[idx])
    }

    fn save_install(
        &mut self,
        record: &AppRecord,
        info: &AppImageInfo,
        pending: Option<&PendingUpdate>,
    ) -> std::result::Result<usize, FailedSave> {
        let metadata = MetadataBackup::take(
            self.paths.app_meta_dir(&record.id),
            pending.map(|_| PendingUpdate::metadata_backup(&self.paths, &record.id)),
        )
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
            .and_then(|()| {
                if pending.is_none() {
                    PendingUpdate::mark_superseded(&self.paths, record)?;
                }
                #[cfg(test)]
                super::tests::interrupt_update("before-save");
                let idx = self.save_record(record.clone())?;
                #[cfg(test)]
                super::tests::interrupt_update("after-save");
                Ok(idx)
            });
        result.map_err(|error| {
            metadata.restore();
            FailedSave {
                error,
                desktop: desktop_before.map(Box::new),
            }
        })
    }

    pub(super) fn save_record(&mut self, record: AppRecord) -> Result<usize> {
        let idx = self
            .apps
            .iter()
            .position(|app| app.id == record.id)
            .unwrap_or(self.apps.len());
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
        result.map(|()| idx)
    }

    fn keep_replaced(
        &self,
        old: Option<&AppRecord>,
        previous: PreviousVersion,
        digest: &str,
    ) -> Result<Option<KeptVersion>> {
        let Some(old) = old else { return Ok(None) };
        if launcher::is_running(&old.path) {
            return Err(LibraryError::Running(old.name.clone()));
        }
        // A reinstall of the recorded digest doesn't add a distinct rollback version.
        if old.sha256 == digest
            && matches!(
                previous,
                PreviousVersion::VerifyAndKeep | PreviousVersion::KeepVerified
            )
        {
            return Ok(None);
        }
        self.keep_version(old, previous)
    }

    fn keep_version(
        &self,
        old: &AppRecord,
        previous: PreviousVersion,
    ) -> Result<Option<KeptVersion>> {
        if !can_keep_previous(old, previous)? {
            return Ok(None);
        }
        let path = if previous != PreviousVersion::Archive || old.path.is_symlink() {
            old.path.clone()
        } else {
            let short = old.sha256.get(..12).unwrap_or(&old.sha256);
            let name = format!("{short}-{}", file_name(&old.path));
            let dest = free_name(&self.paths.versions_dir(&old.id), &old.path, &name);
            match fsutil::move_file(&old.path, &dest) {
                Ok(()) => dest,
                Err(error)
                    if error.raw_os_error()
                        == Some(rustix::io::Errno::NAMETOOLONG.raw_os_error()) =>
                {
                    // Retain the original path so rollback can reuse the full filename.
                    old.path.clone()
                }
                Err(error) => return Err(LibraryError::io("keeping previous version")(error)),
            }
        };
        Ok(Some(KeptVersion {
            version: old.version.clone(),
            path,
            sha256: old.sha256.clone(),
            size: old.size,
            installed_at: old.installed_at,
            fallback_name: old.blank_desktop_name().map(|_| old.name.clone()),
        }))
    }

    /// Only the specified record may already own the source of a placement.
    pub(super) fn check_source(&self, path: &Path, owner: Option<&str>) -> Result<()> {
        if self.source_is_managed(owner, |managed| same_file(managed, path)) {
            return Err(LibraryError::Changed(path.display().to_string()));
        }
        Ok(())
    }

    pub(super) fn source_is_managed(
        &self,
        owner: Option<&str>,
        matches: impl Fn(&Path) -> bool,
    ) -> bool {
        self.apps
            .iter()
            .filter(|app| Some(app.id.as_str()) != owner)
            .any(|app| {
                std::iter::once(&app.path)
                    .chain(app.versions.iter().map(|v| &v.path))
                    .any(|managed| matches(managed))
            })
    }

    fn install_destination(
        &self,
        id: &str,
        info: &AppImageInfo,
        mode: InstallMode,
    ) -> Result<PathBuf> {
        if mode == InstallMode::InPlace {
            return std::path::absolute(&info.path)
                .map_err(LibraryError::io("resolving AppImage path"));
        }
        if let Some(old) = self
            .get(id)
            .filter(|o| same_file(&o.path, &info.path) && !o.path.is_symlink())
        {
            return Ok(old.path.clone());
        }
        let name = self.placement_filename(id, &info.path);
        Ok(free_name(&self.paths.apps_dir, &info.path, &name))
    }

    pub(super) fn placement_filename(&self, id: &str, path: &Path) -> String {
        let name = file_name(path);
        if path.starts_with(self.paths.versions_dir(id)) {
            if let Some((_, original)) = name.split_once('-') {
                return original.to_owned();
            }
        }
        name
    }
}

fn can_keep_previous(old: &AppRecord, previous: PreviousVersion) -> Result<bool> {
    if previous == PreviousVersion::KeepVerified {
        return match old.path.metadata() {
            Ok(meta) => Ok(meta.is_file()),
            Err(error) if fsutil::path_is_missing(&error) => Ok(false),
            Err(error) => Err(LibraryError::io("keeping previous version")(error)),
        };
    }
    match super::removal::verify_current_image(old, None) {
        Err(LibraryError::Changed(_)) => Ok(false),
        Err(LibraryError::Io { source, .. })
            if previous == PreviousVersion::VerifyAndKeep
                && source.kind() == io::ErrorKind::PermissionDenied =>
        {
            Ok(false)
        }
        other => other,
    }
}

fn inherit_versions(
    record: &mut AppRecord,
    old: Option<&AppRecord>,
    kept: Option<&KeptVersion>,
    source: VersionSource<'_>,
) {
    if let Some(old) = old {
        record.last_used = old.last_used;
        record.versions.clone_from(&old.versions);
        // A kept version used as input leaves the retention list, including
        // when installation uses a private copy and the original stays put.
        record.versions.retain(|version| {
            !source.matches(&version.path) && !same_file(&record.path, &version.path)
        });
    }
    if let Some(kept) = kept {
        record.versions.insert(0, kept.clone());
    }
}

struct FailedSave {
    error: LibraryError,
    desktop: Option<Box<DesktopBackup>>,
}

impl FailedSave {
    fn restore_integration(self, paths: &crate::paths::Paths, app: &AppRecord) -> LibraryError {
        if let Some(before) = self.desktop {
            before.restore(paths, app);
        }
        self.error
    }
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

struct Placement {
    mode: InstallMode,
    aside_link: Option<tempfile::TempPath>,
}

impl Placement {
    fn apply_update(info: &AppImageInfo, dest: &Path, previous: &Path) -> Result<Self> {
        let access = previous
            .metadata()
            .map_err(LibraryError::io(
                "reading the installed AppImage permissions",
            ))?
            .mode();
        // Carry over group and other read/execute access without allowing changes to verified bytes.
        let permissions = std::fs::Permissions::from_mode(0o700 | (access & 0o055));
        std::fs::set_permissions(&info.path, permissions)
            .map_err(LibraryError::io("setting the updated AppImage permissions"))?;
        Self::place_preserving_source(info, dest)
    }

    fn apply_rollback(info: &AppImageInfo, dest: &Path) -> Result<Self> {
        fsutil::set_executable(&info.path)
            .map_err(LibraryError::io("making the AppImage executable"))?;
        Self::place_preserving_source(info, dest)
    }

    fn place_preserving_source(info: &AppImageInfo, dest: &Path) -> Result<Self> {
        let mode = if same_entry(&info.path, dest) {
            InstallMode::InPlace
        } else {
            link_or_copy(&info.path, dest).map_err(LibraryError::io(format!(
                "installing to {}",
                dest.display()
            )))?;
            // The update or rollback cleans up its source after commit.
            InstallMode::Copy
        };
        Ok(Self {
            mode,
            aside_link: None,
        })
    }

    fn apply(info: &AppImageInfo, dest: &Path, mode: InstallMode) -> Result<Self> {
        let already_in_place =
            same_file(dest, &info.path) && dest.symlink_metadata().is_ok_and(|m| m.is_file());
        let is_moved_symlink = mode == InstallMode::Move
            && !same_entry(dest, &info.path)
            && info
                .path
                .symlink_metadata()
                .is_ok_and(|meta| meta.file_type().is_symlink());
        if !is_moved_symlink {
            let effective = if already_in_place {
                InstallMode::InPlace
            } else {
                mode
            };
            place(info, dest, effective)?;
            return Ok(Self {
                mode: effective,
                aside_link: None,
            });
        }
        let effective = if already_in_place {
            InstallMode::InPlace
        } else {
            InstallMode::Copy
        };
        place(info, dest, effective)?;
        let aside = move_link_aside(&info.path).map_err(|error| {
            rollback_placement(info, dest, effective);
            LibraryError::io(format!("moving {}", info.path.display()))(error)
        })?;
        Ok(Self {
            mode: effective,
            aside_link: Some(aside),
        })
    }

    fn rollback(self, info: &AppImageInfo, dest: &Path) {
        rollback_placement(info, dest, self.mode);
        if let Some(aside) = self.aside_link {
            let result = aside
                .persist_noclobber(&info.path)
                .map(|_| ())
                .map_err(|mut failure| {
                    failure.path.disable_cleanup(true);
                    io::Error::new(
                        failure.error.kind(),
                        format!(
                            "{}; symlink kept at {}",
                            failure.error,
                            failure.path.display()
                        ),
                    )
                });
            undo(result, "restoring moved AppImage symlink");
        }
    }

    fn finish(self) {
        // Dropping `aside_link` unlinks the renamed-aside source symlink.
        drop(self.aside_link);
    }
}

fn move_link_aside(link: &Path) -> io::Result<tempfile::TempPath> {
    let parent = link
        .parent()
        .ok_or_else(|| io::Error::other("missing symlink parent"))?;
    let aside = tempfile::Builder::new()
        .prefix(".oxilift-moving-")
        .tempfile_in(parent)?
        .into_temp_path();
    std::fs::rename(link, &aside)?;
    Ok(aside)
}

fn place(info: &AppImageInfo, dest: &Path, mode: InstallMode) -> Result<()> {
    if mode == InstallMode::Copy && !same_entry(dest, &info.path) {
        return place_copy(&info.path, dest).map_err(LibraryError::io(format!(
            "installing to {}",
            dest.display()
        )));
    }
    fsutil::set_executable(&info.path)
        .map_err(LibraryError::io("making the AppImage executable"))?;
    if mode == InstallMode::Move && !same_entry(dest, &info.path) {
        place_move(&info.path, dest).map_err(LibraryError::io(format!(
            "installing to {}",
            dest.display()
        )))?;
    }
    Ok(())
}

fn place_move(from: &Path, to: &Path) -> io::Result<()> {
    link_or_copy(from, to)?;
    std::fs::remove_file(from).inspect_err(|_| {
        undo(std::fs::remove_file(to), "undoing placement");
    })
}

fn link_or_copy(from: &Path, to: &Path) -> io::Result<()> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // A hard link never replaces an existing file, unlike rename: a file
    // that appeared at `to` since its name was chosen is left alone.
    match std::fs::hard_link(from, to) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(error),
        // Another filesystem, or one without hard links (FAT, some FUSE):
        // copy, which also never replaces an existing file.
        Err(_) => place_copy(from, to),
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
    // The copy may have a different owner. Keep it readable by the installer.
    mode.set_mode(mode.mode() | 0o500);
    temp.as_file().set_permissions(mode)?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(to).map_err(|error| error.error)?;
    Ok(())
}

fn rollback_placement(info: &AppImageInfo, dest: &Path, mode: InstallMode) {
    if !same_entry(dest, &info.path) {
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

// Keep the selected file intact until commit. If the apps folder is an alias,
// record the destination spelling so recovery recognizes an in-place rollback.
fn rollback_source<'a>(
    old: Option<&AppRecord>,
    source: &'a Path,
    dest: &'a Path,
    pruned: &mut Vec<KeptVersion>,
) -> &'a Path {
    if same_entry(source, dest) {
        return dest;
    }
    if let Some(kept) = old.and_then(|app| app.versions.iter().find(|v| v.path == source)) {
        pruned.push(kept.clone());
    }
    source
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
    backup: Option<PathBuf>,
    temporary: Option<tempfile::TempDir>,
}

impl MetadataBackup {
    fn take(path: PathBuf, durable: Option<PathBuf>) -> io::Result<Self> {
        let mut temporary = None;
        let backup = match path.symlink_metadata() {
            Ok(_) => {
                let backup = if let Some(backup) = durable {
                    backup
                } else {
                    let parent = path
                        .parent()
                        .ok_or_else(|| io::Error::other("no metadata parent"))?;
                    let dir = tempfile::tempdir_in(parent)?;
                    let backup = dir.path().join("previous");
                    temporary = Some(dir);
                    backup
                };
                std::fs::rename(&path, &backup)?;
                Some(backup)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        Ok(Self {
            path,
            backup,
            temporary,
        })
    }

    fn seed(&self) -> io::Result<()> {
        if let Some(backup) = &self.backup {
            std::fs::create_dir(&self.path)?;
            for entry in std::fs::read_dir(backup)? {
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
            if let Err(error) = std::fs::rename(&backup, &self.path) {
                if let Some(dir) = self.temporary {
                    let _ = dir.keep();
                }
                tracing::warn!(%error, path = %backup.display(), "could not restore previous metadata");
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
    if candidate.symlink_metadata().is_err() || same_entry(&candidate, src) {
        return candidate;
    }
    let stem_len = name
        .rsplit_once('.')
        .map_or(name.len(), |(stem, _)| stem.len());
    let (stem, ext) = name.split_at(stem_len);
    let max = rustix::fs::statvfs(dir)
        .ok()
        .and_then(|fs| usize::try_from(fs.f_namemax).ok())
        .filter(|&max| max > 0)
        .unwrap_or(255);
    (2..)
        .map(|n| {
            let suffix = format!(" ({n})");
            let available = max.saturating_sub(suffix.len());
            let ext = &ext[..ext.floor_char_boundary(available)];
            let end = stem.floor_char_boundary(available - ext.len());
            dir.join(format!("{}{suffix}{ext}", &stem[..end]))
        })
        .find(|p| p.symlink_metadata().is_err())
        .unwrap_or(candidate)
}

fn same_file(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}

/// Same directory entry (without equating a symlink in one folder with its target in another).
fn same_entry(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    let dir_of = |p: &Path| {
        let abs = std::path::absolute(p).ok()?;
        Some((
            abs.parent()?.canonicalize().ok()?,
            abs.file_name()?.to_os_string(),
        ))
    };
    matches!((dir_of(a), dir_of(b)), (Some(x), Some(y)) if x == y)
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

    #[test]
    fn symlink_move_rollback_keeps_staged_link_when_source_path_is_occupied() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("Target.AppImage");
        Fixture::app("org.example.Demo", "Demo", "1.0")
            .write_to(&target)
            .unwrap();
        let link = dir.path().join("Link.AppImage");
        std::os::unix::fs::symlink("Target.AppImage", &link).unwrap();
        let info = appimage::inspect(&link).unwrap();
        let dest = dir.path().join("Apps/Link.AppImage");

        let placement = Placement::apply(&info, &dest, InstallMode::Move).unwrap();
        let staged = placement.aside_link.as_ref().unwrap().to_path_buf();
        std::fs::write(&link, b"occupant").unwrap();

        placement.rollback(&info, &dest);

        assert!(!dest.exists());
        assert_eq!(std::fs::read(&link).unwrap(), b"occupant");
        assert_eq!(staged.read_link().unwrap(), Path::new("Target.AppImage"));
    }
}
