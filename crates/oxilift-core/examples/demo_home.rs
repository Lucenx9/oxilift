//! Builds a demo `$HOME` with installed and unmanaged fixture AppImages,
//! for screenshots and manual testing:
//! `cargo run -p oxilift-core --features test-support --example demo_home -- /tmp/demo`
use std::path::{Path, PathBuf};

use oxilift_core::appimage;
use oxilift_core::library::{InstallMode, InstallOptions, Library};
use oxilift_core::paths::Paths;
use oxilift_core::testing::Fixture;

const APPS: &[(&str, &str, &str, &str, u32)] = &[
    ("md.obsidian.Obsidian", "Obsidian", "1.7.7", "gh-releases-zsync|obsidianmd|obsidian-releases|latest|Obsidian-*.AppImage.zsync", 118),
    ("com.cursor.Cursor", "Cursor", "0.45.11", "zsync|https://downloader.cursor.sh/linux/appImage/x64.zsync", 214),
    ("ai.lmstudio.LMStudio", "LM Studio", "0.3.9", "electron", 498),
    ("org.freecad.FreeCAD", "FreeCAD", "1.0.0", "gh-releases-zsync|FreeCAD|FreeCAD|latest|FreeCAD_*.AppImage.zsync", 612),
    ("org.kde.krita", "Krita", "5.2.6", "zsync|https://download.kde.org/stable/krita/updates/Krita-Stable-x86_64.appimage.zsync", 268),
    ("org.inkscape.Inkscape", "Inkscape", "1.4", "", 156),
    ("org.kde.kdenlive", "Kdenlive", "24.12.1", "zsync|https://download.kde.org/stable/kdenlive/updates/kdenlive-latest-x86_64.AppImage.zsync", 142),
    ("com.bitwarden.desktop", "Bitwarden", "2025.1.0", "gh-releases-zsync|bitwarden|clients|latest|Bitwarden-*-x86_64.AppImage.zsync", 98),
    ("net.cozic.joplin", "Joplin", "3.2.12", "gh-releases-zsync|laurent22|joplin|latest|Joplin-*.AppImage.zsync", 172),
];

fn main() {
    let root = PathBuf::from(
        std::env::args()
            .nth(1)
            .unwrap_or_else(|| "/tmp/oxilift-demo".into()),
    );
    let _ = std::fs::remove_dir_all(&root);
    let paths = Paths::under(&root);
    let downloads = root.join("Downloads");
    std::fs::create_dir_all(&downloads).ok();
    let mut lib = match Library::open(paths.clone()) {
        Ok(l) => l,
        Err(e) => return eprintln!("{e}"),
    };
    for (i, app) in APPS.iter().enumerate() {
        if let Err(e) = install_demo_app(&mut lib, &downloads, i, app) {
            return eprintln!("{e}");
        }
    }
    std::fs::create_dir_all(&paths.apps_dir).ok();
    // Not managed yet: offered for adoption and used to try the import flow
    // (Obsidian 1.8.4 imports as an update of the installed 1.7.7).
    for (id, name, version, update) in [
        ("io.balena.etcher", "balenaEtcher", "1.19.25", ""),
        (
            "org.upscayl.Upscayl",
            "Upscayl",
            "2.15.0",
            "gh-releases-zsync|upscayl|upscayl|latest|upscayl-*-linux.AppImage.zsync",
        ),
        (
            "md.obsidian.Obsidian",
            "Obsidian",
            "1.8.4",
            "gh-releases-zsync|obsidianmd|obsidian-releases|latest|Obsidian-*.AppImage.zsync",
        ),
    ] {
        write(
            &with_update_info(Fixture::app(id, name, version), update),
            &downloads.join(format!("{name}-{version}.AppImage")),
        );
    }
    write(
        &Fixture::app("nvim", "nvim", "0.10.4"),
        &paths.apps_dir.join("nvim-0.10.4.appimage"),
    );
    println!("demo home ready: HOME={}", root.display());
}

/// Builds one fixture in Downloads and installs it (moving it).
fn install_demo_app(
    lib: &mut Library,
    downloads: &Path,
    i: usize,
    &(id, name, version, update, _mb): &(&str, &str, &str, &str, u32),
) -> Result<(), String> {
    let file = downloads.join(format!(
        "{}-{version}-x86_64.AppImage",
        name.replace(' ', "-")
    ));
    let mut fx = Fixture::app(id, name, version).file("pad", &vec![i as u8; 4096 * (i + 1)]);
    if update == "electron" {
        fx = fx.file("resources/app-update.yml", b"provider: generic\n");
    } else {
        fx = with_update_info(fx, update);
    }
    write(&fx, &file);
    let info = appimage::inspect(&file).map_err(|e| e.to_string())?;
    let opts = InstallOptions {
        mode: InstallMode::Move,
        settings: None,
        keep_versions: 2,
    };
    if let Err(e) = lib.install(&info, &opts) {
        eprintln!("{e}");
    }
    Ok(())
}

fn with_update_info(fx: Fixture, update: &str) -> Fixture {
    if update.is_empty() {
        fx
    } else {
        fx.update_info(update)
    }
}

fn write(fx: &Fixture, path: &Path) {
    if let Err(e) = fx.write_to(path) {
        eprintln!("{}: {e}", path.display());
    }
}
