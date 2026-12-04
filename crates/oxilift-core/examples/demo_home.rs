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
    for (i, (id, name, version, update, _mb)) in APPS.iter().enumerate() {
        let file = downloads.join(format!(
            "{}-{version}-x86_64.AppImage",
            name.replace(' ', "-")
        ));
        let mut fx = Fixture::app(id, name, version).file("pad", &vec![i as u8; 4096 * (i + 1)]);
        if update == &"electron" {
            fx = fx.file("resources/app-update.yml", b"provider: generic\n");
        } else if !update.is_empty() {
            fx = fx.update_info(update);
        }
        write(&fx, &file);
        let info = match appimage::inspect(&file) {
            Ok(i) => i,
            Err(e) => return eprintln!("{e}"),
        };
        let opts = InstallOptions {
            mode: InstallMode::Move,
            settings: None,
            keep_versions: 2,
        };
        if let Err(e) = lib.install(&info, &opts) {
            eprintln!("{e}");
        }
    }
    std::fs::create_dir_all(&paths.apps_dir).ok();
    for (name, dir) in [
        ("balenaEtcher-1.19.25-x64", &downloads),
        ("upscayl-2.15.0-linux", &downloads),
    ] {
        write(
            &Fixture::app("unmanaged", name, "1"),
            &dir.join(format!("{name}.AppImage")),
        );
    }
    write(
        &Fixture::app("nvim", "nvim", "0.10.4"),
        &paths.apps_dir.join("nvim-0.10.4.appimage"),
    );
    println!("demo home ready: HOME={}", root.display());
}

fn write(fx: &Fixture, path: &Path) {
    if let Err(e) = fx.write_to(path) {
        eprintln!("{}: {e}", path.display());
    }
}
