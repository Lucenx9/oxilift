use super::*;
use crate::testing::PNG_1X1;

#[test]
fn install_imports_icon_referenced_by_absolute_path() {
    assert_installed_icon("/usr/share/tool/custom.png", "usr/share/tool/custom.png");
}

#[test]
fn install_imports_icon_referenced_by_filename() {
    assert_installed_icon("custom.png", "custom.png");
}

#[test]
fn install_imports_themed_icon_referenced_by_filename() {
    assert_installed_icon(
        "custom.png",
        "usr/share/icons/hicolor/48x48/apps/custom.png",
    );
}

#[test]
fn install_imports_named_icon_from_pixmaps() {
    assert_installed_icon("custom", "usr/share/pixmaps/custom.png");
}

fn assert_installed_icon(icon: &str, bundled_path: &str) {
    let env = env();
    let image = env.downloads.join("Tool.AppImage");
    let desktop = format!("[Desktop Entry]\nName=Tool\nExec=AppRun\nIcon={icon}\n");
    Fixture::default()
        .file("tool.desktop", desktop.as_bytes())
        .file(bundled_path, PNG_1X1)
        .write_to(&image)
        .unwrap();

    let info = appimage::inspect(&image).unwrap();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let record = lib.install(&info, &InstallOptions::default()).unwrap();

    let desktop = std::fs::read_to_string(env.paths.desktop_file(&record.id)).unwrap();
    assert_eq!(
        DesktopFile::parse(&desktop).main("Icon"),
        Some("oxilift-tool"),
        "{icon}"
    );
    let stored = integration::icon_path(&env.paths, &record.id).unwrap();
    let installed = env.paths.hicolor_dir().join("48x48/apps/oxilift-tool.png");
    assert_eq!(std::fs::read(stored).unwrap(), PNG_1X1);
    assert_eq!(std::fs::read(installed).unwrap(), PNG_1X1);
}
