use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gtk::gio::prelude::*;
use gtk::{gio, glib};

pub(super) struct FolderWatch {
    folders: RefCell<Vec<PathBuf>>,
    managed_files: RefCell<BTreeSet<PathBuf>>,
    monitors: RefCell<Vec<gio::FileMonitor>>,
    reload_pending: Cell<Option<bool>>,
    reload: Box<dyn Fn()>,
}

impl FolderWatch {
    pub(super) fn new(reload: impl Fn() + 'static) -> Rc<Self> {
        Rc::new(Self {
            folders: RefCell::default(),
            managed_files: RefCell::default(),
            monitors: RefCell::default(),
            reload_pending: Cell::new(None),
            reload: Box::new(reload),
        })
    }

    pub(super) fn set_folders(self: &Rc<Self>, folders: Vec<PathBuf>) {
        self.folders.replace(folders);
        self.rewatch();
    }

    pub(super) fn set_managed_files(self: &Rc<Self>, paths: BTreeSet<PathBuf>) {
        if *self.managed_files.borrow() != paths {
            self.managed_files.replace(paths);
            self.rewatch();
        }
    }

    fn rewatch(self: &Rc<Self>) {
        let paths = self
            .folders
            .borrow()
            .iter()
            .filter_map(|path| std::path::absolute(path).ok())
            .collect::<BTreeSet<_>>();
        let mut monitors = self.monitors.borrow_mut();
        for monitor in monitors.drain(..) {
            monitor.cancel();
        }
        let mut resolver = WatchResolver::default();
        let targets: BTreeSet<_> = paths.iter().map(|path| resolver.target(path)).collect();
        let managed = self.managed_files.borrow();
        let managed_targets: Vec<_> = managed.iter().map(|path| resolver.target(path)).collect();
        let watched_paths = paths
            .union(&targets)
            .cloned()
            .chain(managed.iter().cloned())
            .chain(managed_targets)
            .chain(resolver.links)
            .collect();
        let mut directories = folder_ancestors(&watched_paths);
        for path in targets.iter().filter(|path| path.is_dir()) {
            directories.entry(path.clone()).or_default();
        }
        for (path, children) in directories {
            monitors.extend(self.monitor_directory(&path, children, targets.contains(&path)));
        }
    }

    fn monitor_directory(
        self: &Rc<Self>,
        path: &Path,
        children: BTreeSet<PathBuf>,
        watch_contents: bool,
    ) -> Option<gio::FileMonitor> {
        let monitor = gio::File::for_path(path)
            .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
            .ok()?;
        let directory = path.to_owned();
        let weak = Rc::downgrade(self);
        monitor.connect_changed(move |_, file, other, event| {
            if matches!(
                event,
                gio::FileMonitorEvent::Changed | gio::FileMonitorEvent::AttributeChanged
            ) {
                return;
            }
            let rewatch = !children.is_empty()
                && [Some(file), other]
                    .into_iter()
                    .flatten()
                    .filter_map(gio::File::path)
                    .any(|changed| changed == directory || children.contains(&changed));
            if !watch_contents && !rewatch {
                return;
            }
            if let Some(watch) = weak.upgrade() {
                watch.queue_reload(rewatch);
            }
        });
        Some(monitor)
    }

    fn queue_reload(self: &Rc<Self>, rewatch: bool) {
        let pending = self.reload_pending.get();
        self.reload_pending
            .set(Some(rewatch || pending.unwrap_or_default()));
        if pending.is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(250), move || {
            if let Some(watch) = weak.upgrade() {
                if watch.reload_pending.take() == Some(true) {
                    watch.rewatch();
                }
                (watch.reload)();
            }
        });
    }
}

/// A move higher in the tree can leave a content monitor attached to the
/// old directory. Watch each existing ancestor for its relevant child.
fn folder_ancestors(paths: &BTreeSet<PathBuf>) -> BTreeMap<PathBuf, BTreeSet<PathBuf>> {
    let mut parents: BTreeMap<PathBuf, BTreeSet<PathBuf>> = BTreeMap::new();
    for path in paths {
        for (child, parent) in path.ancestors().zip(path.ancestors().skip(1)) {
            parents
                .entry(parent.to_path_buf())
                .or_default()
                .insert(child.to_path_buf());
        }
    }
    parents.retain(|parent, _| parent.is_dir());
    parents
}

#[derive(Default)]
struct WatchResolver {
    links: BTreeSet<PathBuf>,
    read_links: BTreeMap<PathBuf, Option<PathBuf>>,
}

impl WatchResolver {
    /// Remember every symlink on the route, including links to missing paths.
    fn target(&mut self, path: &Path) -> PathBuf {
        let mut pending = path.to_path_buf();
        // Bound the walk like Linux pathname resolution when links cycle.
        for _ in 0..=40 {
            let mut prefix = PathBuf::new();
            let mut parts = pending.components();
            let next = parts.find_map(|part| self.next_link(&mut prefix, part));
            let Some(target) = next else {
                return prefix;
            };
            pending = prefix.join(target).join(parts.as_path());
        }
        path.to_path_buf()
    }

    fn next_link(&mut self, prefix: &mut PathBuf, part: Component<'_>) -> Option<PathBuf> {
        if part == Component::ParentDir && prefix.is_dir() {
            prefix.pop();
            return None;
        }
        prefix.push(part.as_os_str());
        if !matches!(part, Component::Normal(_)) {
            return None;
        }
        let target = self
            .read_links
            .entry(prefix.clone())
            .or_insert_with(|| prefix.read_link().ok())
            .clone()?;
        self.links.insert(prefix.clone());
        prefix.pop();
        Some(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn watches_the_links_between_the_installed_path_and_its_target() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        for dir in ["adopted", "channel", "released"] {
            std::fs::create_dir(root.join(dir)).unwrap();
        }
        let adopted = root.join("adopted/App.AppImage");
        let current = root.join("channel/Current.AppImage");
        let released = root.join("released/Release.AppImage");
        symlink("../channel/Current.AppImage", &adopted).unwrap();
        symlink("../released/Release.AppImage", &current).unwrap();

        let mut resolver = WatchResolver::default();
        assert_eq!(resolver.target(&adopted), released);
        assert_eq!(resolver.links, BTreeSet::from([adopted, current]));
    }
}
