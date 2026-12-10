use std::ffi::OsString;
use std::io::{self, Write};
use std::path::Path;

use gtk::glib::ExitCode;
use oxilift_core::config::Config;
use oxilift_core::host::Host;
use oxilift_core::library::{Library, LibraryError};
use oxilift_core::paths::Paths;
use serde::Serialize;

use crate::i18n::{fill, gettext};

pub fn run(args: &[OsString]) -> Option<ExitCode> {
    let (name, args) = args.split_first()?;
    let name = name.to_str()?;
    let syntax = match name {
        "list" => "oxilift list [--json]",
        "install" => "oxilift install [--] FILE",
        _ => return None,
    };
    crate::i18n::set_language(None);
    let result = match (name, args) {
        (_, [flag]) if flag == "--help" || flag == "-h" => {
            println!("{}", fill("Usage: {}", &[syntax]));
            return Some(ExitCode::SUCCESS);
        }
        ("list", []) => list(false),
        ("list", [flag]) if flag == "--json" => list(true),
        ("install", [path]) if !path.as_encoded_bytes().starts_with(b"-") => {
            install(Path::new(path))
        }
        ("install", [separator, path]) if separator == "--" => install(Path::new(path)),
        _ => {
            eprintln!("{}", fill("Usage: {}", &[syntax]));
            return Some(ExitCode::new(2));
        }
    };
    Some(report(result))
}

fn report(result: anyhow::Result<()>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("oxilift: {error}");
            ExitCode::FAILURE
        }
    }
}

#[derive(Serialize)]
struct ListedApp<'a> {
    id: &'a str,
    name: &'a str,
    version: Option<&'a str>,
    path: &'a Path,
}

fn list(json: bool) -> anyhow::Result<()> {
    let mut apps = Library::read_apps(&Paths::from_env())?;
    apps.sort_by(|a, b| a.id.cmp(&b.id));
    let mut stdout = io::stdout().lock();
    if json {
        let rows: Vec<_> = apps
            .iter()
            .map(|app| ListedApp {
                id: &app.id,
                name: &app.name,
                version: app.version.as_deref(),
                path: &app.path,
            })
            .collect();
        serde_json::to_writer(&mut stdout, &rows)?;
        writeln!(stdout)?;
    } else {
        writeln!(
            stdout,
            "{}\t{}\t{}",
            gettext("App ID"),
            gettext("Name"),
            gettext("Version")
        )?;
        for app in apps {
            writeln!(
                stdout,
                "{}\t{}\t{}",
                app.id.escape_debug(),
                app.name.escape_debug(),
                app.version.as_deref().unwrap_or("—").escape_debug()
            )?;
        }
    }
    Ok(())
}

fn install(path: &Path) -> anyhow::Result<()> {
    let paths = Paths::from_env();
    let (mut library, image) =
        Library::open_for_local_install(paths.clone(), path).map_err(install_error)?;
    let config = Config::load(&paths.config_file())?;
    library.set_apps_dir(paths.with_apps_dir(config.storage.apps_dir).apps_dir);
    let app = library
        .install_local_copy(image, &config.integration, config.storage.keep_versions)
        .map_err(install_error)?;
    if let Some(((need_major, need_minor), (have_major, have_minor))) = app
        .glibc_required
        .zip(Host::current().glibc)
        .filter(|(need, have)| need > have)
    {
        eprintln!(
            "{}",
            fill(
                "Needs {}; this system has {}. It may not start.",
                &[
                    &format!("glibc {need_major}.{need_minor}"),
                    &format!("glibc {have_major}.{have_minor}")
                ]
            )
        );
    }
    writeln!(io::stdout().lock(), "{}", app.id)?;
    Ok(())
}

fn install_error(error: LibraryError) -> anyhow::Error {
    match error {
        LibraryError::Io { ref source, .. } if source.kind() == io::ErrorKind::WouldBlock => {
            anyhow::Error::msg(gettext(
                "The library is busy. Close Oxilift or wait for the other command to finish.",
            ))
        }
        LibraryError::WrongArchitecture { image, host } => anyhow::Error::msg(fill(
            "This file is for {}. Choose the {} build for this computer.",
            &[&image.to_string(), &host.to_string()],
        )),
        LibraryError::LauncherSource => anyhow::Error::msg(gettext(
            "An Oxilift launcher was selected. Choose the AppImage file to install.",
        )),
        other => other.into(),
    }
}
