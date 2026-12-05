use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};

use super::*;

#[test]
fn volume_trash_uses_a_sticky_shared_directory_or_a_private_fallback() {
    for mode in [0o1777, 0o777] {
        let volume = tempfile::tempdir().unwrap();
        let top = volume.path();
        let paths = Paths::under(top);
        let shared = top.join(".Trash");
        fs::create_dir(&shared).unwrap();
        fs::set_permissions(&shared, fs::Permissions::from_mode(mode)).unwrap();
        let source = top.join("Apps/Demo #1.AppImage");
        fs::create_dir(top.join("Apps")).unwrap();
        fs::write(&source, b"reviewed").unwrap();
        let stamp = FileStamp::of(&source).unwrap();
        let entry =
            PendingTrash::reserve_at(Location::Shared(top.into()), &paths, &source, stamp).unwrap();
        let uid = rustix::process::geteuid().as_raw();
        let trash = if mode == 0o1777 {
            shared.join(uid.to_string())
        } else {
            top.join(format!(".Trash-{uid}"))
        };

        entry.move_in(&paths, &source).unwrap();
        let info = fs::read_to_string(trash.join("info/Demo #1.AppImage.trashinfo")).unwrap();
        assert!(info
            .lines()
            .any(|line| line == "Path=Apps/Demo%20%231.AppImage"));
        assert_eq!(
            fs::read(trash.join("files/Demo #1.AppImage")).unwrap(),
            b"reviewed"
        );
        entry.restore(&paths, &source).unwrap();
        assert_eq!(fs::read(source).unwrap(), b"reviewed");
    }
}

#[test]
fn linked_volume_trash_roots_cannot_redirect_a_move() {
    let volume = tempfile::tempdir().unwrap();
    let top = volume.path();
    let other = tempfile::tempdir().unwrap();
    let uid = rustix::process::geteuid().as_raw();
    symlink(other.path(), top.join(".Trash")).unwrap();
    symlink(other.path(), top.join(format!(".Trash-{uid}"))).unwrap();
    let image = top.join("Demo.AppImage");
    fs::write(&image, b"reviewed").unwrap();

    let result = PendingTrash::reserve_at(
        Location::Shared(top.into()),
        &Paths::under(top),
        &image,
        FileStamp::of(&image).unwrap(),
    );
    assert!(result.is_err());
    assert_eq!(fs::read(image).unwrap(), b"reviewed");
    assert_eq!(fs::read_dir(other.path()).unwrap().count(), 0);
}

#[test]
fn a_racing_replacement_is_returned_to_the_original_name() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    fs::create_dir_all(&paths.data_home).unwrap();
    let image = home.path().join("Demo.AppImage");
    fs::write(&image, b"reviewed").unwrap();
    let entry = PendingTrash::reserve(&paths, &image, FileStamp::of(&image).unwrap()).unwrap();
    fs::rename(&image, home.path().join("original")).unwrap();
    symlink("somewhere", &image).unwrap();

    assert!(entry.move_in(&paths, &image).is_err());
    assert_eq!(fs::read_link(&image).unwrap(), Path::new("somewhere"));
    assert_eq!(
        fs::read_dir(paths.data_home.join("Trash/files"))
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn only_unsupported_rename_errors_offer_permanent_removal() {
    let path = Path::new("Demo.AppImage");
    for errno in [Errno::INVAL, Errno::OPNOTSUPP, Errno::NOSYS, Errno::XDEV] {
        assert!(matches!(
            move_error(path, errno.into()),
            LibraryError::TrashUnavailable { .. }
        ));
    }
    for errno in [Errno::IO, Errno::ACCESS, Errno::EXIST, Errno::NOENT] {
        assert!(matches!(
            move_error(path, errno.into()),
            LibraryError::Io { .. }
        ));
    }
}

#[test]
fn a_volume_with_world_writable_private_trash_is_unavailable() {
    let volume = tempfile::tempdir().unwrap();
    let top = volume.path();
    let uid = rustix::process::geteuid().as_raw();
    let private = top.join(format!(".Trash-{uid}"));
    fs::create_dir(&private).unwrap();
    fs::set_permissions(&private, fs::Permissions::from_mode(0o777)).unwrap();
    let image = top.join("Volume.AppImage");
    fs::write(&image, b"reviewed").unwrap();

    let result = PendingTrash::reserve_at(
        Location::Shared(top.into()),
        &Paths::under(top),
        &image,
        FileStamp::of(&image).unwrap(),
    );
    assert!(matches!(result, Err(LibraryError::TrashUnavailable { path, .. }) if path == image));
    assert_eq!(fs::read(image).unwrap(), b"reviewed");
    assert_eq!(fs::read_dir(private).unwrap().count(), 0);
}
