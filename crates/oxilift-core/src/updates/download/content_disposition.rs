use std::path::Path;

use reqwest::header::{HeaderMap, CONTENT_DISPOSITION};

pub(super) fn filename(headers: &HeaderMap) -> Option<String> {
    let values = headers.get_all(CONTENT_DISPOSITION);
    let mut values = values.iter();
    let value = values.next()?.to_str().ok()?;
    if values.next().is_some() {
        return None;
    }

    let (mut basic, mut extended) = (None, None);
    for parameter in parameters(value) {
        let Some((key, value)) = parameter.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let field = if key.eq_ignore_ascii_case("filename") {
            &mut basic
        } else if key.eq_ignore_ascii_case("filename*") {
            &mut extended
        } else {
            continue;
        };
        if field.replace(value.trim()).is_some() {
            return None;
        }
    }
    extended
        .and_then(extended_filename)
        .filter(|name| valid_filename(name))
        .or_else(|| {
            basic
                .and_then(basic_filename)
                .filter(|name| valid_filename(name))
                .map(str::to_owned)
        })
}

fn parameters(value: &str) -> impl Iterator<Item = &str> {
    let (mut quoted, mut escaped) = (false, false);
    value
        .split(move |ch| {
            if std::mem::take(&mut escaped) {
                return false;
            }
            match ch {
                '"' => quoted = !quoted,
                '\\' if quoted => escaped = true,
                ';' => return !quoted,
                _ => {}
            }
            false
        })
        .skip(1)
}

fn basic_filename(value: &str) -> Option<&str> {
    if let Some(quoted) = value.strip_prefix('"') {
        let name = quoted.strip_suffix('"')?;
        return (!name.contains('"')).then_some(name);
    }
    value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
        .then_some(value)
}

fn extended_filename(value: &str) -> Option<String> {
    let (charset, rest) = value.split_once('\'')?;
    let (_, encoded) = rest.split_once('\'')?;
    if !charset.eq_ignore_ascii_case("UTF-8") {
        return None;
    }
    let bytes = glib::Uri::unescape_bytes(encoded, Some("/\\")).ok()?;
    std::str::from_utf8(&bytes).ok().map(str::to_owned)
}

fn valid_filename(name: &str) -> bool {
    super::super::valid_image_filename(Path::new(name))
        && name == name.trim()
        && !name.contains(['\\', '"'])
        && !name.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderValue;

    #[test]
    fn uses_valid_appimage_names_from_http_parameters() {
        for (disposition, expected) in [
            ("attachment; filename=Demo.AppImage", Some("Demo.AppImage")),
            (
                "attachment; Filename=\"Demo; Tool.AppImage\"",
                Some("Demo; Tool.AppImage"),
            ),
            (
                "attachment; filename*=UTF-8'en'D%C3%A9mo.AppImage",
                Some("Démo.AppImage"),
            ),
            (
                "attachment; filename=valid.AppImage; filename*=UTF-8''%2Fbad.AppImage",
                Some("valid.AppImage"),
            ),
            ("attachment; filename=\"../Demo.AppImage\"", None),
            ("attachment; filename=\"C:\\Demo.AppImage\"", None),
            ("attachment; filename*=UTF-8''bad%00.AppImage", None),
            (
                "attachment; filename=first.AppImage; FILENAME=second.AppImage",
                None,
            ),
            ("attachment; filename=Demo.tar.gz", None),
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(CONTENT_DISPOSITION, HeaderValue::from_static(disposition));
            assert_eq!(filename(&headers).as_deref(), expected, "{disposition}");
        }
    }
}
