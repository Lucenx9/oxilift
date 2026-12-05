use std::ffi::OsString;
use std::io;
use std::iter::Peekable;
use std::path::Path;
use std::process::Command;

use crate::library::LaunchOptions;

/// Replaces the program of an `Exec` line with the launcher, adding launch
/// options and keeping the original arguments and field codes.
pub fn rewrite_exec(exec: &str, launcher: &Path, launch: &LaunchOptions) -> String {
    DesktopExec::new(exec, launch).render(launcher)
}

/// The image itself is selected by Oxilift. Only the arguments and supported
/// env options come from the packaged Exec.
pub(crate) struct DesktopExec {
    environment: Environment,
    arguments: String,
}

impl DesktopExec {
    pub(super) fn new(exec: &str, launch: &LaunchOptions) -> Self {
        let (mut environment, rest) = packaged_command(exec).unwrap_or_default();
        environment.assignments.extend(
            launch
                .env
                .iter()
                .filter(|(key, _)| valid_variable(key))
                .map(|(key, value)| quote_arg(&format!("{key}={value}"))),
        );
        let arguments = launch
            .args
            .iter()
            .map(|arg| quote_arg(arg))
            .chain((!rest.is_empty()).then_some(rest))
            .collect::<Vec<_>>()
            .join(" ");
        Self {
            environment,
            arguments,
        }
    }

    /// One expandable operand per assignment, followed by the image arguments.
    /// The leading word also allows a launch with zero operands.
    pub(crate) fn operands(&self) -> String {
        format!(
            "AppRun {} {}",
            self.environment.assignments.join(" "),
            self.arguments
        )
    }

    fn split_operands<'a>(
        &self,
        argv: &'a [OsString],
    ) -> io::Result<(&'a [OsString], &'a [OsString])> {
        argv.get(1..)
            .and_then(|args| args.split_at_checked(self.environment.assignments.len()))
            .ok_or_else(|| io::Error::other("missing desktop environment assignment"))
    }

    pub(crate) fn configure(self, command: &mut Command, argv: Vec<OsString>) -> io::Result<()> {
        let (environment, args) = self.split_operands(&argv)?;
        self.environment.apply_options(command);
        for operand in environment {
            let (key, value) = assignment(operand)?;
            command.env(key, value);
        }
        command.args(args);
        Ok(())
    }

    /// Keep app-specific environment settings inside the terminal. The
    /// emulator itself needs the host display, D-Bus and runtime environment.
    pub(crate) fn terminal_argv(
        &self,
        image: &Path,
        directory: Option<&Path>,
        argv: Vec<OsString>,
    ) -> io::Result<Vec<OsString>> {
        let (environment, operands) = self.split_operands(&argv)?;
        let mut args = vec![OsString::from("/usr/bin/env")];
        args.extend(self.environment.flags());
        for operand in environment {
            assignment(operand)?;
            args.push(operand.clone());
        }

        // Terminal servers can start children in their own working directory.
        // Pass the path as data to a fixed command; this also works with BusyBox env.
        let cwd =
            self.environment.directory.as_ref().map(|dir| {
                directory.map_or_else(|| Path::new(dir).to_owned(), |base| base.join(dir))
            });
        if let Some(dir) = cwd.as_deref().or(directory) {
            args.extend([
                "/bin/sh".into(),
                "-c".into(),
                r#"cd "$0" && exec "$@""#.into(),
                std::path::absolute(dir)?.into(),
            ]);
        } else if image.as_os_str().as_encoded_bytes().contains(&b'=') {
            // env treats a program name containing '=' as another assignment.
            args.extend(["/bin/sh".into(), "-c".into(), r#"exec "$0" "$@""#.into()]);
        }
        args.push(image.into());
        args.extend_from_slice(operands);
        Ok(args)
    }

    pub(super) fn render(&self, launcher: &Path) -> String {
        let launcher = launcher.to_string_lossy();
        let mut parts = self.environment.desktop_prefix();
        if launcher.contains(['%', '=']) {
            // GIO probes before expanding percent codes. env treats any path
            // containing '=' as another assignment until it sees a program.
            parts.extend([
                "/bin/sh".into(),
                "-c".into(),
                quote_arg(r#"exec "$0" "$@""#),
            ]);
        }
        parts.push(quote_arg(&launcher));
        if !self.arguments.is_empty() {
            parts.push(self.arguments.clone());
        }
        parts.join(" ")
    }
}

fn assignment(operand: &std::ffi::OsStr) -> io::Result<(&str, &str)> {
    operand
        .to_str()
        .and_then(|s| s.split_once('='))
        .filter(|(key, _)| valid_variable(key))
        .ok_or_else(|| io::Error::other("invalid desktop environment assignment"))
}

fn valid_variable(key: &str) -> bool {
    !key.is_empty() && !key.starts_with('-') && !key.contains(['=', '\0'])
}

/// Keep scalar field codes outside literal quotes so GIO substitutes one
/// shell-quoted word. List fields are only valid as standalone arguments.
fn packaged_assignment(key: &str, value: &str) -> String {
    let mut literal = format!("{key}=");
    let mut encoded = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            literal.push(c);
            continue;
        }
        match chars.next() {
            None | Some('%') => literal.push('%'),
            Some(field @ ('c' | 'k' | 'u' | 'f' | 'd' | 'n')) => {
                encoded.push_str(&quote_arg(&literal));
                literal.clear();
                encoded.extend(['%', field]);
            }
            _ => {}
        }
    }
    if !literal.is_empty() {
        encoded.push_str(&quote_arg(&literal));
    }
    encoded
}

fn packaged_command(exec: &str) -> Option<(Environment, String)> {
    if exec.contains('\0') {
        return None;
    }
    let file = glib::KeyFile::new();
    file.set_value("Desktop Entry", "Exec", exec);
    let argv = glib::shell_parse_argv(file.string("Desktop Entry", "Exec").ok()?).ok()?;
    let mut args = argv.iter().map(|arg| arg.to_str().unwrap_or("")).peekable();
    let env = match args.next()? {
        "env" | "/usr/bin/env" | "/bin/env" => {
            let env = Environment::take(&mut args)?;
            args.next()?; // Discard the wrapped executable as well.
            env
        }
        _ => Environment::default(),
    };
    let arguments = args.map(quote_template_arg).collect::<Vec<_>>().join(" ");
    Some((env, arguments))
}

/// Quotes per the Desktop Entry spec, then escapes for the string level.
pub(super) fn quote_arg(arg: &str) -> String {
    quote_template_arg(&arg.replace('%', "%%"))
}

fn quote_template_arg(arg: &str) -> String {
    const RESERVED: &[char] = &[
        ' ', '\t', '\n', '\r', '"', '\'', '\\', '>', '<', '~', '|', '&', ';', '$', '*', '?', '#',
        '(', ')', '`',
    ];
    let quoted = if arg.contains(RESERVED) || arg.is_empty() {
        let mut s = String::from("\"");
        for c in arg.chars() {
            if matches!(c, '"' | '`' | '$' | '\\') {
                s.push('\\');
            }
            s.push(c);
        }
        s.push('"');
        s
    } else {
        arg.to_owned()
    };
    quoted
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t")
}

#[derive(Default)]
struct Environment {
    clear: bool,
    unset: Vec<String>,
    directory: Option<String>,
    assignments: Vec<String>,
}

impl Environment {
    fn take<'a>(args: &mut Peekable<impl Iterator<Item = &'a str>>) -> Option<Self> {
        let mut env = Self::default();
        env.take_options(args)?;
        while let Some((key, value)) = args.peek().and_then(|arg| arg.split_once('=')) {
            if !valid_variable(key) {
                return None;
            }
            env.assignments.push(packaged_assignment(key, value));
            args.next();
        }
        Some(env)
    }

    fn take_options<'a>(
        &mut self,
        args: &mut Peekable<impl Iterator<Item = &'a str>>,
    ) -> Option<()> {
        while let Some(arg) = args.next_if(|arg| arg.starts_with('-')) {
            match arg {
                "--" => {
                    self.clear |= args.next_if_eq(&"-").is_some();
                    break;
                }
                "-" => {
                    self.clear = true;
                    break;
                }
                "-i" | "--ignore-environment" => self.clear = true,
                "-u" | "--unset" => self.unset.push(args.next()?.replace("%%", "%")),
                "-C" | "--chdir" => self.directory = Some(args.next()?.replace("%%", "%")),
                _ => self.attached_option(arg)?,
            }
        }
        Some(())
    }

    fn attached_option(&mut self, arg: &str) -> Option<()> {
        if let Some(key) = arg
            .strip_prefix("--unset=")
            .or_else(|| arg.strip_prefix("-u"))
        {
            self.unset.push(key.replace("%%", "%"));
        } else {
            self.directory = Some(
                arg.strip_prefix("--chdir=")
                    .or_else(|| arg.strip_prefix("-C"))?
                    .replace("%%", "%"),
            );
        }
        Some(())
    }

    fn flags(&self) -> Vec<OsString> {
        let mut args = Vec::new();
        if self.clear {
            args.push("-i".into());
        }
        for key in &self.unset {
            args.extend(["-u".into(), key.into()]);
        }
        args
    }

    fn desktop_prefix(&self) -> Vec<String> {
        let mut args: Vec<_> = self
            .flags()
            .into_iter()
            .map(|arg| quote_arg(&arg.to_string_lossy()))
            .collect();
        if let Some(dir) = &self.directory {
            args.extend(["-C".into(), quote_arg(dir)]);
        }
        args.extend(self.assignments.iter().cloned());
        if !args.is_empty() {
            args.insert(0, "env".into());
        }
        args
    }

    fn apply_options(self, command: &mut Command) {
        if self.clear {
            command.env_clear();
        }
        for key in self.unset {
            command.env_remove(key);
        }
        if let Some(dir) = self.directory {
            let base = command.get_current_dir().unwrap_or_else(|| Path::new("."));
            command.current_dir(base.join(dir));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn terminal_command_rejects_an_expanded_assignment_without_a_key() {
        let exec = DesktopExec::new("env PROFILE=value AppRun", &LaunchOptions::default());
        let operands = ["AppRun", "invalid"].map(OsString::from).to_vec();
        assert!(exec
            .terminal_argv(Path::new("/image"), None, operands)
            .is_err());
    }

    #[test]
    fn terminal_command_applies_the_working_directory_and_environment_to_the_image() {
        let tmp = tempfile::tempdir().unwrap();
        let image = tmp.path().join("probe=terminal");
        symlink("/bin/sh", &image).unwrap();
        let subdir = tmp.path().join("project files");
        std::fs::create_dir(&subdir).unwrap();
        let exec = DesktopExec::new(
            r#"env -i -C "project files" PROFILE=custom AppRun"#,
            &LaunchOptions::default(),
        );
        let operands = [
            "AppRun",
            "PROFILE=custom",
            "-c",
            r#"printf '%s\n' "$PROFILE" "$PWD" "$1" "${UNRELATED-unset}""#,
            "probe",
            "two words;$HOME",
        ];
        let args = exec
            .terminal_argv(
                &image,
                Some(tmp.path()),
                operands.map(OsString::from).to_vec(),
            )
            .unwrap();
        let output = Command::new(&args[0])
            .args(&args[1..])
            .env("UNRELATED", "outside")
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("custom\n{}\ntwo words;$HOME\nunset\n", subdir.display())
        );
    }
}
