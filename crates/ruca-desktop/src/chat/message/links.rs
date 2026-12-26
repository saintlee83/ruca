//! Chat hrefs are decoded once and resolved by the same rooted source
//! lookup as terminal diagnostics. Never pass a local target to the OS.
use crate::{
    terminal::{LinkWorkspace, Source, SourcePosition, source_diagnostic},
    terminal_session::decode_uri_path,
};
use std::path::Path;

pub(crate) fn external(href: &str) -> bool {
    let Some((scheme, rest)) = href.split_once(':') else {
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
        "http" | "https" => {
            rest.starts_with("//")
                && !rest.starts_with("///")
                && !rest.contains('\\')
                && url.host().is_some()
        }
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
    let first = text.split(['-', '#']).next()?;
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

/// The file a link leads to that was written in the folder `cwd`, or by an agent at work there.
pub(crate) fn resolve_from(href: &str, workspace: LinkWorkspace<'_>, cwd: &Path) -> Option<Source> {
    let href = href.trim();
    if external(href) || href.chars().any(char::is_control) {
        return None;
    }
    // Orca's wrapped tool paths reserve '#' and '?' for the filename.
    // Decode at most once and never redirect a nested value to a browser.
    if let Some(encoded) = href.strip_prefix("#orca-native-chat-file-path=") {
        let name = decode_uri_path(encoded)?;
        return workspace.source(workspace.path, &name, None);
    }
    let (decoded, location) = if let Some(encoded) = href.strip_prefix("#orca-native-chat-file=") {
        (decode_uri_path(encoded)?, None)
    } else {
        if href.starts_with('#') {
            return None;
        }
        let (path, hash) = href
            .split_once('#')
            .map_or((href, None), |(path, hash)| (path, Some(hash)));
        let position = hash.and_then(|hash| fragment(hash.split('?').next()?));
        (path_text(path.split('?').next()?)?, position)
    };
    // Some linters print zero for the first column. Keep the named line.
    let (file, at) = source_diagnostic(&decoded)
        .or_else(|| decoded.strip_suffix(":0").and_then(source_diagnostic))
        .map_or((decoded.as_str(), None), |(name, pos)| (name, Some(pos)));
    // Reject URI schemes, drive-relative paths and Windows device names.
    // The diagnostic suffix has already been split off.
    let mut plain = file;
    if cfg!(windows) && Path::new(file).is_absolute() && file.as_bytes().get(1) == Some(&b':') {
        plain = &file[2..];
    }
    if plain.contains(':') || file.ends_with(['/', '\\']) {
        return None;
    }
    workspace.source(cwd, file, location.or(at))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io};

    fn resolve(href: &str, workspace: LinkWorkspace<'_>) -> Option<Source> {
        resolve_from(href, workspace, workspace.path)
    }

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
            "#orca-native-chat-file=src%2F%ED%95%9C%20%EA%B8%80.md%3A2%3A3".into(),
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
        assert_eq!(
            resolve("src/한%20글.md:2:0", scope)
                .unwrap()
                .position
                .unwrap()
                .byte("one\ntwo"),
            4
        );
        assert_eq!(
            resolve("#orca-native-chat-file-path=src%2F%2520", scope)
                .unwrap()
                .path,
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
                    url::Url::from_file_path(outside.path().join("other"))
                        .unwrap()
                        .as_str(),
                    scope
                )
                .is_none()
            );
        }
        Ok(())
    }
}
