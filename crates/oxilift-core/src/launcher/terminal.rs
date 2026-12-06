//! Hand an argv to the host's terminal emulator without shell interpretation.

use std::{ffi::OsString, io, path::Path};

pub(super) fn launch(argv: &[OsString]) -> io::Result<super::Launch> {
    // Prefer the desktop's configured terminal, then the distribution
    // alternative. Older systems may only provide the emulator itself.
    for (program, execute) in [
        ("xdg-terminal-exec", None),
        ("x-terminal-emulator", Some("-e")),
        ("ptyxis", Some("--")),
        ("kgx", Some("-e")),
        ("gnome-terminal", Some("--")),
        ("konsole", Some("-e")),
        ("xfce4-terminal", Some("-x")),
        ("xterm", Some("-e")),
    ] {
        let mut command = super::host_command(Path::new(program));
        command.args(execute).args(argv);
        match super::spawn(command) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            result => return result,
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "this app needs a terminal emulator; install xdg-terminal-exec or a supported terminal",
    ))
}
