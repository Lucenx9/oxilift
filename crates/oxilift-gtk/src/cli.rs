use std::ffi::OsString;
use std::io::{self, Write};
use std::path::Path;

use gtk::glib::ExitCode;
use oxilift_core::config::Config;
use oxilift_core::host::Host;
use oxilift_core::library::{AppRecord, Library, LibraryError};
use oxilift_core::paths::Paths;
use serde::Serialize;

use crate::i18n::{fill, gettext};

mod doctor;
mod update;

enum Command {
    List,
    Install,
    Check,
    Update,
    Rollback,
    Remove,
    Doctor,
}

const NAMES: [&str; 7] = [
    "list", "install", "check", "update", "rollback", "remove", "doctor",
];

impl Command {
    fn parse(name: &str) -> Option<(Self, &'static str)> {
        Some(match name {
            "list" => (Self::List, "oxilift list [--json]"),
            "install" => (Self::Install, "oxilift install [--] FILE"),
            "check" => (Self::Check, "oxilift check --scheduled"),
            "update" => (Self::Update, "oxilift update --all"),
            "rollback" => (Self::Rollback, "oxilift rollback [--] APP"),
            "remove" => (Self::Remove, "oxilift remove [--] APP"),
            "doctor" => (Self::Doctor, "oxilift doctor"),
            _ => return None,
        })
    }

    fn execute(self, args: &[OsString]) -> Option<anyhow::Result<()>> {
        Some(match (self, args) {
            (Self::List, []) => list(false),
            (Self::List, [flag]) if flag == "--json" => list(true),
            (Self::Install, args) => install(Path::new(operand(args)?)),
            (Self::Check, [flag]) if flag == "--scheduled" => {
                crate::update_center::scheduled::run()
            }
            (Self::Update, [flag]) if flag == "--all" => update::all(),
            (Self::Rollback, args) => rollback(operand(args)?.to_str()?),
            (Self::Remove, args) => remove(operand(args)?.to_str()?),
            (Self::Doctor, []) => doctor::run(),
            _ => return None,
        })
    }
}

fn operand(args: &[OsString]) -> Option<&std::ffi::OsStr> {
    match args {
        [arg] if !arg.as_encoded_bytes().starts_with(b"-") => Some(arg),
        [separator, arg] if separator == "--" => Some(arg),
        _ => None,
    }
}

/// The commands' syntax, for `oxilift --help`.
pub fn help() -> String {
    NAMES
        .iter()
        .filter_map(|name| Command::parse(name))
        .fold(gettext("Commands:"), |help, (_, syntax)| {
            format!("{help}\n  {syntax}")
        })
}

pub fn run(args: &[OsString]) -> Option<ExitCode> {
    let (name, args) = args.split_first()?;
    let (command, syntax) = Command::parse(name.to_str()?)?;
    crate::i18n::set_language(None);
    if matches!(args, [flag] if flag == "--help" || flag == "-h") {
        println!("{}", fill("Usage: {}", &[syntax]));
        return Some(ExitCode::SUCCESS);
    }
    crate::logging::init_cli();
    let Some(result) = command.execute(args) else {
        eprintln!("{}", fill("Usage: {}", &[syntax]));
        return Some(ExitCode::new(2));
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

fn open_writer() -> anyhow::Result<(Library, Config)> {
    let paths = Paths::from_env();
    let mut library = Library::open_exclusive(paths.clone()).map_err(install_error)?;
    let config = Config::load(&paths.config_file())
        .map_err(|_| anyhow::Error::msg(gettext("Configuration: unreadable")))?;
    library.set_apps_dir(
        paths
            .with_apps_dir(config.storage.apps_dir.clone())
            .apps_dir,
    );
    Ok((library, config))
}

/// The app with this ID, or the only one with this name or command name.
fn find_app<'a>(library: &'a Library, selector: &str) -> anyhow::Result<&'a AppRecord> {
    if let Some(app) = library.get(selector) {
        return Ok(app);
    }
    let mut matches = library.apps().iter().filter(|app| {
        [&app.id, &app.name, &app.command_name()]
            .into_iter()
            .any(|name| name.eq_ignore_ascii_case(selector))
    });
    match (matches.next(), matches.next()) {
        (Some(app), None) => Ok(app),
        _ => Err(anyhow::Error::msg(gettext(
            "Choose an unambiguous app ID from oxilift list.",
        ))),
    }
}

fn rollback(selector: &str) -> anyhow::Result<()> {
    let (mut library, config) = open_writer()?;
    let app = find_app(&library, selector)?;
    let id = app.id.clone();
    let version = app
        .versions
        .first()
        .ok_or_else(|| anyhow::Error::msg(gettext("No previous version to restore.")))?
        .sha256
        .clone();
    library
        .rollback(&id, &version, config.storage.keep_versions)
        .map_err(install_error)?;
    writeln!(io::stdout().lock(), "{}", id.escape_debug())?;
    Ok(())
}

/// Moves the AppImage to Trash and deletes older versions and integration.
/// User data stays: the desktop app shows it for review before deleting it.
fn remove(selector: &str) -> anyhow::Result<()> {
    let (mut library, _) = open_writer()?;
    let id = find_app(&library, selector)?.id.clone();
    let plan = library.removal_plan(&id, false)?;
    library.remove(&plan).map_err(install_error)?;
    writeln!(io::stdout().lock(), "{}", id.escape_debug())?;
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
        LibraryError::TrashUnavailable { path, source } => anyhow::Error::msg(fill(
            "Trash is unavailable for {} ({}). Enable Trash on this volume or remove the app in Oxilift.",
            &[&crate::paths_display(&path), &source.to_string()],
        )),
        LibraryError::LauncherSource => anyhow::Error::msg(gettext(
            "An Oxilift launcher was selected. Choose the AppImage file to install.",
        )),
        other => other.into(),
    }
}
