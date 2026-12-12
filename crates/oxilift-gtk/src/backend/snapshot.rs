//! Builds the Library and sidebar's read-only view of installed and discovered AppImages.

use std::collections::{HashMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use oxilift_core::library::{AppRecord, Library};
use oxilift_core::paths::Paths;
use oxilift_core::updates::{self, Source, Support};
use oxilift_core::{appimage, integration, launcher};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SourceKind {
    GitHub,
    Codeberg,
    GitLab,
    Https,
    Zsync,
    InApp,
    Unknown,
}

impl SourceKind {
    pub fn is_supported(self) -> bool {
        !matches!(self, Self::InApp | Self::Unknown)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Integrated,
    NotIntegrated,
    Unmanaged,
}

/// One row of the library: a managed app or an unmanaged file.
#[derive(Debug, Clone)]
pub struct Entry {
    /// Set for managed apps.
    pub record: Option<AppRecord>,
    pub name: String,
    pub version: Option<String>,
    pub path: PathBuf,
    pub size: u64,
    pub status: Status,
    pub source: SourceKind,
    pub running: bool,
    pub icon: Option<PathBuf>,
    pub last_used: Option<u64>,
    pub installed_at: u64,
    /// Newer version found by the last update check.
    pub update: Option<String>,
    /// A managed app whose AppImage isn't at its recorded path (moved or
    /// deleted outside Oxilift). Kept for Details and removal; not
    /// launchable.
    pub missing: bool,
    /// Start of the file probe that found this managed AppImage present.
    pub present_at: Option<Instant>,
    /// Retained AppImage files that still exist and their current sizes.
    pub kept_sizes: HashMap<PathBuf, u64>,
}

impl Entry {
    pub fn id(&self) -> Option<&str> {
        self.record.as_ref().map(|r| r.id.as_str())
    }
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub entries: Vec<Entry>,
    /// (folder, number of AppImages in it)
    pub locations: Vec<(PathBuf, usize)>,
    pub(crate) location_ids: LocationIds,
    /// Bytes of current AppImages and of kept versions.
    pub storage: (u64, u64),
    pub apps_volume: AppsVolume,
    /// AppImages in the user's Downloads folder (for the empty state).
    pub in_downloads: Vec<PathBuf>,
    /// App icons, decoded on the worker.
    pub icons: Vec<(PathBuf, gtk::gdk::Texture)>,
}

pub(crate) type LocationIds = HashMap<PathBuf, (u64, u64)>;

pub(crate) fn path_in_location(path: &Path, location: &Path, ids: &LocationIds) -> bool {
    path.parent().is_some_and(|parent| {
        parent == location
            || ids
                .get(parent)
                .is_some_and(|id| ids.get(location) == Some(id))
    })
}

/// Managed AppImage bytes on the filesystem that holds the apps folder.
#[derive(Debug, Clone, Copy, Default)]
pub struct AppsVolume {
    device: Option<u64>,
    btrfs_id: Option<[u8; 16]>,
    pub capacity: Option<u64>,
    pub current: u64,
    pub kept: u64,
}

impl AppsVolume {
    fn at(dir: &Path) -> Self {
        let Some((existing, device)) = dir
            .ancestors()
            .find_map(|path| path.metadata().ok().map(|file| (path, file.dev())))
        else {
            return Self::default();
        };
        Self {
            device: Some(device),
            btrfs_id: oxilift_core::fsutil::btrfs_filesystem_id(existing),
            capacity: filesystem_bytes(existing, "filesystem::size"),
            ..Self::default()
        }
    }

    fn size_here(&self, path: &Path, file: &std::fs::Metadata) -> u64 {
        // Btrfs gives subvolumes different devices but a shared capacity.
        if self.device == Some(file.dev())
            || self
                .btrfs_id
                .is_some_and(|id| btrfs_file_id(path, file.dev()) == Some(id))
        {
            file.len()
        } else {
            0
        }
    }
}

fn btrfs_file_id(path: &Path, device: u64) -> Option<[u8; 16]> {
    oxilift_core::fsutil::btrfs_filesystem_id(path).or_else(|| {
        // The size is known even if the image cannot be opened for reading.
        let target = path.canonicalize().ok()?;
        let parent = target.parent()?;
        if parent.metadata().ok()?.dev() != device {
            return None;
        }
        oxilift_core::fsutil::btrfs_filesystem_id(parent)
    })
}

/// Free bytes on the filesystem holding `dir` (or its nearest existing
/// parent, for an apps folder that isn't created yet).
pub(crate) fn free_space(dir: &Path) -> Option<u64> {
    filesystem_bytes(dir, "filesystem::free")
}

fn filesystem_bytes(dir: &Path, attribute: &str) -> Option<u64> {
    use gtk::gio::prelude::FileExt;
    let existing = dir.ancestors().find(|p| p.exists())?;
    gtk::gio::File::for_path(existing)
        .query_filesystem_info(attribute, gtk::gio::Cancellable::NONE)
        .ok()
        .map(|i| i.attribute_uint64(attribute))
}

fn source_kind(record: &AppRecord) -> SourceKind {
    match updates::classify(record) {
        Support::Supported(
            Source::GithubReleases { .. }
            | Source::GithubDirect { .. }
            | Source::GithubAsset { .. },
        ) => SourceKind::GitHub,
        Support::Supported(Source::Codeberg { .. }) => SourceKind::Codeberg,
        Support::Supported(Source::GitLab { .. }) => SourceKind::GitLab,
        Support::Supported(Source::Https { .. }) => SourceKind::Https,
        Support::Supported(Source::Zsync { .. }) => SourceKind::Zsync,
        Support::Unavailable => SourceKind::InApp,
        Support::Unknown => SourceKind::Unknown,
    }
}

impl Entry {
    /// Library row for an installed app.
    pub(super) fn managed(
        paths: &Paths,
        r: &AppRecord,
        running: bool,
        volume: &mut AppsVolume,
    ) -> Self {
        let probe_started = Instant::now();
        let file = image_file_metadata(&r.path);
        if let Some(file) = &file {
            volume.current = volume
                .current
                .saturating_add(volume.size_here(&r.path, file));
        }
        Self {
            name: r.name.clone(),
            version: r.version.clone(),
            path: r.path.clone(),
            size: file.as_ref().map_or(r.size, std::fs::Metadata::len),
            status: if r.settings.integration.is_integrated()
                && integration::menu_entry_allows_display(paths, &r.id)
            {
                Status::Integrated
            } else {
                Status::NotIntegrated
            },
            source: source_kind(r),
            running,
            icon: integration::icon_path(paths, &r.id),
            last_used: r.last_used,
            installed_at: r.installed_at,
            update: None,
            missing: file.is_none(),
            present_at: file.map(|_| probe_started),
            kept_sizes: r
                .versions
                .iter()
                .filter_map(|v| {
                    let file = image_file_metadata(&v.path)?;
                    volume.kept = volume.kept.saturating_add(volume.size_here(&v.path, &file));
                    Some((v.path.clone(), file.len()))
                })
                .collect(),
            record: Some(r.clone()),
        }
    }
}

fn image_file_metadata(path: &Path) -> Option<std::fs::Metadata> {
    path.metadata().ok().filter(std::fs::Metadata::is_file)
}

fn unmanaged_entry(path: PathBuf, running: bool) -> Entry {
    let file_name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (name, version) = appimage::name_and_version_from_filename(&file_name);
    let meta = std::fs::metadata(&path).ok();
    Entry {
        record: None,
        name,
        version,
        size: meta.as_ref().map_or(0, |m| m.len()),
        status: Status::Unmanaged,
        source: SourceKind::Unknown,
        running,
        icon: None,
        // Access time also moves when a file is read, so it isn't a launch.
        last_used: None,
        installed_at: 0,
        update: None,
        missing: false,
        present_at: None,
        kept_sizes: HashMap::new(),
        path,
    }
}

pub(super) fn build_snapshot(
    lib: &Library,
    watched: &[PathBuf],
    downloads: Option<&Path>,
    progress: impl Fn(usize, usize),
) -> Snapshot {
    let unmanaged = lib.find_unmanaged(watched);
    let managed = lib.apps();
    let running = launcher::running_files(
        managed
            .iter()
            .map(|record| record.path.as_path())
            .chain(unmanaged.iter().map(PathBuf::as_path)),
    );
    let total = managed.len() + unmanaged.len();
    let mut entries = Vec::with_capacity(total);
    let mut apps_volume = AppsVolume::at(&lib.paths().apps_dir);
    for record in managed {
        let running = running.contains(&record.path);
        let entry = Entry::managed(lib.paths(), record, running, &mut apps_volume);
        entries.push(entry);
        progress(entries.len(), total);
    }
    let current = entries
        .iter()
        .filter(|entry| !entry.missing)
        .map(|entry| entry.size)
        .sum();
    for path in unmanaged {
        let running = running.contains(&path);
        entries.push(unmanaged_entry(path, running));
        progress(entries.len(), total);
    }

    let (locations, location_ids) = snapshot_locations(
        &entries,
        std::iter::once(&lib.paths().apps_dir).chain(watched),
    );
    let kept = entries
        .iter()
        .flat_map(|entry| entry.kept_sizes.values())
        .sum();
    let in_downloads = downloads
        .filter(|dir| {
            let id = oxilift_core::fsutil::directory_id(dir);
            !locations.iter().any(|(location, _)| {
                location == dir || id.is_some_and(|id| location_ids.get(location) == Some(&id))
            })
        })
        .map(|d| {
            lib.find_unmanaged(&[d.to_path_buf()])
                .into_iter()
                .filter(|p| p.parent() == Some(d))
                .collect()
        })
        .unwrap_or_default();
    Snapshot {
        entries,
        locations,
        location_ids,
        storage: (current, kept),
        apps_volume,
        in_downloads,
        icons: Vec::new(),
    }
}

fn snapshot_locations<'a>(
    entries: &[Entry],
    folders: impl Iterator<Item = &'a PathBuf>,
) -> (Vec<(PathBuf, usize)>, LocationIds) {
    let mut seen = HashSet::new();
    let folders: Vec<_> = folders.filter(|&dir| seen.insert(dir)).collect();
    let parents: HashSet<_> = folders
        .iter()
        .map(|dir| dir.as_path())
        .chain(entries.iter().filter_map(|entry| entry.path.parent()))
        .collect();
    let ids = parents
        .into_iter()
        .filter_map(|dir| Some((dir.to_owned(), oxilift_core::fsutil::directory_id(dir)?)))
        .collect();
    let locations = folders
        .into_iter()
        .map(|dir| {
            let count = entries
                .iter()
                .filter(|entry| path_in_location(&entry.path, dir, &ids))
                .count();
            (dir.clone(), count)
        })
        .collect();
    (locations, ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxilift_core::library::InstallOptions;
    use oxilift_core::testing::Fixture;

    impl Entry {
        pub(crate) fn install_fixture(library: &mut Library, version: &str) -> Self {
            let paths = library.paths().clone();
            let image = paths.home.join(format!("Demo-{version}.AppImage"));
            Fixture::app("org.example.Demo", "Demo", version)
                .write_to(&image)
                .unwrap();
            let info = appimage::inspect(&image).unwrap();
            let record = library.install(&info, &InstallOptions::default()).unwrap();
            Self::managed(&paths, record, false, &mut AppsVolume::default())
        }
    }

    #[test]
    fn storage_meter_counts_only_appimages_on_the_selected_volume() {
        let root = tempfile::tempdir().unwrap();
        let Ok(other) = tempfile::tempdir_in("/dev/shm") else {
            return;
        };
        if root.path().metadata().unwrap().dev() == other.path().metadata().unwrap().dev() {
            return;
        }
        let mut library = Library::open(Paths::under(root.path())).unwrap();
        let apps = library.paths().apps_dir.clone();
        for version in ["1.0", "2.0"] {
            Entry::install_fixture(&mut library, version);
        }
        let demo = library.get("org.example.Demo").unwrap();
        let local = (demo.size, demo.versions[0].size);
        let foreign = other.path().join("Foreign.AppImage");
        Fixture::app("org.example.Foreign", "Foreign", "1.0")
            .write_to(&foreign)
            .unwrap();
        let info = appimage::inspect(&foreign).unwrap();
        let foreign_size = library
            .install(
                &info,
                &InstallOptions {
                    mode: oxilift_core::library::InstallMode::InPlace,
                    ..InstallOptions::default()
                },
            )
            .unwrap()
            .size;

        for (dir, (current, kept)) in [
            (apps, local),
            (other.path().join("Not created yet"), (foreign_size, 0)),
        ] {
            library.set_apps_dir(dir);
            let snapshot = build_snapshot(&library, &[], None, |_, _| {});
            assert_eq!(snapshot.storage, (local.0 + foreign_size, local.1));
            assert_eq!(snapshot.apps_volume.current, current);
            assert_eq!(snapshot.apps_volume.kept, kept);
        }
    }

    #[test]
    #[ignore = "requires the Btrfs fixture mounted under OXILIFT_TEST_BTRFS_ROOT"]
    fn storage_meter_counts_sibling_btrfs_subvolumes_as_one_filesystem() {
        let root =
            PathBuf::from(std::env::var_os("OXILIFT_TEST_BTRFS_ROOT").expect("Btrfs fixture root"));
        let volume = AppsVolume::at(&root.join("main/apps"));
        let local = root.join("main/apps/Current.AppImage");
        let sibling = root.join("main/retained/Previous.AppImage");
        let other = root.join("other/Foreign.AppImage");
        let local_file = local.metadata().unwrap();
        let sibling_file = sibling.metadata().unwrap();
        let other_file = other.metadata().unwrap();
        assert_ne!(local_file.dev(), sibling_file.dev());
        assert!(volume.capacity.is_some_and(|capacity| capacity > 0));
        assert_eq!(volume.size_here(&local, &local_file), local_file.len());
        assert_eq!(
            volume.size_here(&sibling, &sibling_file),
            sibling_file.len()
        );
        assert_eq!(volume.size_here(&other, &other_file), 0);
    }

    #[test]
    fn storage_counts_the_files_still_on_disk() {
        let root = tempfile::tempdir().unwrap();
        let mut library = Library::open(Paths::under(root.path())).unwrap();
        for version in ["1.0", "2.0"] {
            Entry::install_fixture(&mut library, version);
        }
        let app = library.get("org.example.Demo").unwrap();
        let kept = &app.versions[0];

        assert_eq!(
            build_snapshot(&library, &[], None, |_, _| {}).storage,
            (app.size, kept.size)
        );
        std::fs::remove_file(&app.path).unwrap();
        let kept_size = kept.size + 4096;
        std::fs::OpenOptions::new()
            .write(true)
            .open(&kept.path)
            .unwrap()
            .set_len(kept_size)
            .unwrap();
        let snapshot = build_snapshot(&library, &[], None, |_, _| {});
        assert_eq!(snapshot.storage, (0, kept_size));
        assert_eq!(
            snapshot.entries[0].kept_sizes.get(&kept.path),
            Some(&kept_size)
        );
        std::fs::remove_file(&kept.path).unwrap();
        let snapshot = build_snapshot(&library, &[], None, |_, _| {});
        assert_eq!(snapshot.storage, (0, 0));
        assert!(snapshot.entries[0].missing);
        assert!(snapshot.entries[0].kept_sizes.is_empty());
    }

    #[test]
    fn snapshot_keeps_hidden_and_removed_desktop_entries_out_of_the_app_menu() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::under(root.path());
        let mut library = Library::open(paths.clone()).unwrap();

        for (name, no_display) in [
            ("Hidden", true),
            ("Visible", false),
            ("Removed", false),
            ("Masked", false),
        ] {
            let hidden = name == "Masked";
            let desktop = format!(
                "[Desktop Entry]\nType=Application\nName={name}\nExec=AppRun %f\nNoDisplay={no_display}\nHidden={hidden}\nMimeType=text/plain;\n"
            );
            let image = root.path().join(format!("{name}.AppImage"));
            Fixture::default()
                .file(&format!("org.example.{name}.desktop"), desktop.as_bytes())
                .write_to(&image)
                .unwrap();
            let info = appimage::inspect(&image).unwrap();
            let installed = library.install(&info, &InstallOptions::default()).unwrap();
            let desktop_path = paths.desktop_file(&installed.id);
            let entry = std::fs::read_to_string(&desktop_path).unwrap();
            assert!(entry.contains("MimeType=text/plain;"));
            if name == "Removed" {
                std::fs::remove_file(desktop_path).unwrap();
            }
        }

        let snapshot = build_snapshot(&library, &[], None, |_, _| {});
        let status = |name| {
            &snapshot
                .entries
                .iter()
                .find(|app| app.name == name)
                .unwrap()
                .status
        };
        assert_eq!(*status("Hidden"), Status::NotIntegrated);
        assert_eq!(*status("Visible"), Status::Integrated);
        assert_eq!(*status("Removed"), Status::NotIntegrated);
        assert_eq!(*status("Masked"), Status::NotIntegrated);
    }

    #[test]
    fn snapshot_lists_the_apps_folder_once_when_also_watched() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::under(root.path());
        let apps = paths.apps_dir.clone();
        let archive = root.path().join("Archive");
        let library = Library::open(paths).unwrap();

        let snapshot = build_snapshot(&library, &[archive.clone(), apps.clone()], None, |_, _| {});

        assert_eq!(snapshot.locations, vec![(apps, 0), (archive, 0)]);
    }

    #[test]
    fn downloads_discovered_through_an_alias_are_not_offered_for_adoption() {
        let root = tempfile::tempdir().unwrap();
        let downloads = root.path().join("Downloads");
        let alias = root.path().join("Watched");
        std::fs::create_dir(&downloads).unwrap();
        std::os::unix::fs::symlink(&downloads, &alias).unwrap();
        Fixture::app("org.example.Loose", "Loose", "1.0")
            .write_to(&downloads.join("Loose.AppImage"))
            .unwrap();
        let library = Library::open(Paths::under(root.path())).unwrap();

        let snapshot = build_snapshot(
            &library,
            std::slice::from_ref(&alias),
            Some(&downloads),
            |_, _| {},
        );
        assert_eq!(snapshot.entries.len(), 1);
        assert_eq!(snapshot.locations.last(), Some(&(alias, 1)));
        assert!(snapshot.in_downloads.is_empty());
    }
}
