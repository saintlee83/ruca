//! Chat hrefs are decoded once and resolved by the same rooted source
//! lookup as terminal diagnostics. Never pass a local target to the OS.
use crate::{
    terminal::{LinkWorkspace, Source, SourcePosition, source_diagnostic},
    terminal_session::decode_uri_path,
};
use std::path::Path;

pub(super) fn external(href: &str) -> bool {
    let Some((scheme, _)) = href.split_once(':') else {
        return false;
    };
    if !["http", "https", "mailto"]
        .iter()
        .any(|s| scheme.eq_ignore_ascii_case(s))
        || href.chars().any(char::is_control)
    {
        return false;
    }
    url::Url::parse(href).is_ok_and(|url| match url.scheme() {
        "http" | "https" => url.host().is_some(),
        "mailto" => !url.path().is_empty(),
        _ => false,
    })
}

fn fragment(text: &str) -> Option<SourcePosition> {
    let lower = decode_uri_path(text)?.to_ascii_lowercase();
    let text = lower
        .strip_prefix("line-")
        .or_else(|| lower.strip_prefix("line"))
        .or_else(|| lower.strip_prefix('l'))?;
    // GitHub-style ranges open at their first location.
    let first = text.split('-').next()?;
    let (line, column) = match first.split_once(['c', ':']) {
        Some((line, column)) => (line, Some(column.parse().ok()?)),
        None => (first, None),
    };
    SourcePosition::from_one_based(line.parse().ok()?, column)
}

fn path_text(path: &str) -> Option<String> {
    let mut value = path;
    let mut file = false;
    if let Some((scheme, rest)) = path.split_once(':') {
        if scheme.eq_ignore_ascii_case("file") {
            file = true;
            value = if let Some(authority) = rest.strip_prefix("//") {
                let (host, path) = authority.split_at(authority.find('/')?);
                if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
                    return None;
                }
                path
            } else {
                rest
            };
        } else if scheme.eq_ignore_ascii_case("sandbox") {
            file = true;
            value = rest;
        }
    }
    let decoded = decode_uri_path(value)?;
    if decoded.starts_with("//")
        || decoded.starts_with('\\')
        || decoded.starts_with("/\\")
        || decoded.chars().any(char::is_control)
    {
        return None;
    }
    #[cfg(windows)]
    let decoded = if file && decoded.starts_with('/') && decoded.as_bytes().get(2) == Some(&b':') {
        decoded[1..].to_owned()
    } else {
        decoded
    };
    if file && !Path::new(&decoded).is_absolute() {
        return None;
    }
    Some(decoded)
}

pub(crate) fn resolve(href: &str, workspace: LinkWorkspace<'_>) -> Option<Source> {
    let href = href.trim();
    if external(href) || href.starts_with('#') || href.chars().any(char::is_control) {
        return None;
    }
    let (path, hash) = href
        .split_once('#')
        .map_or((href, None), |(name, hash)| (name, Some(hash)));
    let decoded = path_text(path.split('?').next()?)?;
    let (file, at) = source_diagnostic(&decoded)
        .map_or((decoded.as_str(), None), |(name, pos)| (name, Some(pos)));
    let fragment = hash.and_then(|hash| fragment(hash.split('?').next()?));
    // Reject URI schemes, drive-relative paths and Windows device names.
    // The diagnostic suffix has already been split off.
    let mut plain = file;
    if cfg!(windows) && Path::new(file).is_absolute() && file.as_bytes().get(1) == Some(&b':') {
        plain = &file[2..];
    }
    if plain.contains(':') || file.ends_with(['/', '\\']) {
        return None;
    }
    workspace.source(workspace.path, file, fragment.or(at))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io};

    #[test]
    fn locations_are_one_based_decoded_once_and_bound_to_regular_workspace_files() -> io::Result<()>
    {
        let temp = tempfile::tempdir()?;
        let path = ruca_workspace::canonical_path(temp.path())?;
        fs::create_dir(path.join("src"))?;
        let source = "src/한 글.md";
        let full = path.join(source);
        fs::write(&full, "one\n한글z\nlast")?;
        fs::write(path.join("src/%20"), "literal percent encoding")?;
        let root = cap_std::fs::Dir::open_ambient_dir(&path, cap_std::ambient_authority())?;
        let scope = LinkWorkspace {
            path: &path,
            root: &root,
        };
        let url = url::Url::from_file_path(&full).unwrap();
        for href in [
            format!("{source}:2:3"),
            "./src/%ED%95%9C%20%EA%B8%80.md:2:3".into(),
            "src/한%20글.md?x=1#L2C3-L4C2".into(),
            "src/한%20글.md:1:1#line-2C3".into(),
            "src/한%20글.md#%4C2C3".into(),
            format!("{url}#L2C3"),
            format!("sandbox:{}#L2C3", url.path()),
            format!("file://localhost{}#L2C3", url.path()),
        ] {
            let got = resolve(&href, scope).unwrap_or_else(|| panic!("{href}"));
            assert_eq!(got.path, Path::new(source));
            assert_eq!(got.position.unwrap().byte("one\n한글z\nlast"), 10);
        }
        assert_eq!(
            resolve("src/%2520", scope).unwrap().path,
            Path::new("src/%20")
        );
        for href in [
            "../outside",
            "%2e%2e/outside",
            "src/%2e%2e/%2e%2e/file",
            "%2fgit/bad",
            "src/%FF",
            "src/%00bad",
            "src/bad%0a",
            "file://remote/share",
            "file:////server/share",
            "//host/a",
            "file:///\\server/share",
            "file:relative",
            "javascript:alert(1)",
            "data:text/html,hello",
            "https://example.invalid/local",
            "mailto:local@example.invalid",
            "#L1",
            ".git/config",
            "missing",
            "src",
        ] {
            assert!(resolve(href, scope).is_none(), "{href}");
        }
        #[cfg(unix)]
        {
            let outside = tempfile::tempdir()?;
            fs::write(outside.path().join("other"), "outside")?;
            std::os::unix::fs::symlink(outside.path(), path.join("outside"))?;
            std::os::unix::fs::symlink(&full, path.join("alias"))?;
            assert!(resolve("outside/other:2", scope).is_none());
            assert!(resolve("alias", scope).is_none());
            assert!(
                resolve(
                    &url::Url::from_file_path(outside.path().join("other"))
                        .unwrap()
                        .to_string(),
                    scope
                )
                .is_none()
            );
        }
        Ok(())
    }
}
