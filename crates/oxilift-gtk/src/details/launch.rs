//! Text forms of launch options: arguments as one shell-like line, the
//! environment as `KEY=value` lines.

use crate::i18n::{fill, gettext};

/// Splits a shell-like line: whitespace separates, '…' and "…" group,
/// backslash escapes outside single quotes. No expansion of any kind.
pub fn parse_args(line: &str) -> Result<Vec<String>, String> {
    let mut args = Vec::new();
    let mut current: Option<String> = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => args.extend(current.take()),
            '\'' => read_quoted(
                &mut chars,
                '\'',
                false,
                current.get_or_insert_with(String::new),
            )?,
            '"' => read_quoted(
                &mut chars,
                '"',
                true,
                current.get_or_insert_with(String::new),
            )?,
            '\\' => {
                let next = chars.next().ok_or_else(trailing_backslash)?;
                current.get_or_insert_with(String::new).push(next);
            }
            c => current.get_or_insert_with(String::new).push(c),
        }
    }
    args.extend(current);
    Ok(args)
}

/// Reads up to the closing `close` quote; backslash escapes when `escapes`.
fn read_quoted(
    chars: &mut std::str::Chars<'_>,
    close: char,
    escapes: bool,
    out: &mut String,
) -> Result<(), String> {
    while let Some(c) = chars.next() {
        match c {
            c if c == close => return Ok(()),
            '\\' if escapes => out.push(chars.next().ok_or_else(trailing_backslash)?),
            c => out.push(c),
        }
    }
    Err(fill("A {} quote isn’t closed.", &[&close.to_string()]))
}

fn trailing_backslash() -> String {
    gettext("The line ends with a backslash; add the character it escapes.")
}

/// The inverse of [`parse_args`]: quotes only what needs quoting.
pub fn join_args(args: &[String]) -> String {
    args.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ")
}

fn quote(arg: &str) -> String {
    let plain = !arg.is_empty()
        && arg
            .chars()
            .all(|c| c.is_alphanumeric() || "-_=./:,@%+".contains(c));
    if plain {
        arg.to_owned()
    } else {
        format!("'{}'", arg.replace('\'', r"'\''"))
    }
}

/// `KEY=value` per line; blank lines and `#` comments are skipped.
pub fn parse_env(text: &str) -> Result<Vec<(String, String)>, String> {
    text.lines()
        .map(str::trim_start)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let (key, value) = l
                .split_once('=')
                .ok_or_else(|| fill("“{}” is not KEY=value", &[l]))?;
            let key = key.trim();
            if valid_key(key) {
                Ok((key.to_owned(), value.to_owned()))
            } else {
                Err(fill("“{}” is not a valid variable name", &[key]))
            }
        })
        .collect()
}

fn valid_key(key: &str) -> bool {
    let mut chars = key.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub fn format_env(env: &[(String, String)]) -> String {
    env.iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    #[test]
    fn args_round_trip() {
        assert_eq!(
            parse_args(r#"--ozone-platform-hint=auto  --title "My Notes" 'a b' c\ d"#).unwrap(),
            s(&[
                "--ozone-platform-hint=auto",
                "--title",
                "My Notes",
                "a b",
                "c d"
            ])
        );
        assert_eq!(parse_args("  ").unwrap(), Vec::<String>::new());
        assert_eq!(parse_args("''").unwrap(), s(&[""]));
        assert!(parse_args("'open").is_err());
        assert!(parse_args("\"open").is_err());
        assert!(parse_args("x\\").is_err());
        let tricky = s(&["it's", "a b", "", "$HOME", "plain-1"]);
        assert_eq!(parse_args(&join_args(&tricky)).unwrap(), tricky);
    }

    #[test]
    fn env_lines() {
        assert_eq!(
            parse_env("GTK_USE_PORTAL=1\n\n# comment\nA_B=x=y\n").unwrap(),
            vec![
                ("GTK_USE_PORTAL".to_owned(), "1".to_owned()),
                ("A_B".to_owned(), "x=y".to_owned())
            ]
        );
        assert!(parse_env("1BAD=x").is_err());
        assert!(parse_env("NOVALUE").is_err());
        let env = vec![("K".to_owned(), "v w".to_owned())];
        assert_eq!(parse_env(&format_env(&env)).unwrap(), env);
    }

    #[test]
    fn env_values_keep_significant_whitespace() {
        let env = vec![
            ("TITLE".to_owned(), " Notes  ".to_owned()),
            ("SEPARATOR".to_owned(), " ".to_owned()),
        ];
        assert_eq!(parse_env(&format_env(&env)).unwrap(), env);
    }
}
