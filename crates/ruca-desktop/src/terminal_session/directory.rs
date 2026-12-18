//! OSC 7 assigns directory names to terminal panes. Decode the shell's file
//! URI before deciding whether it names a local path or a network share.
use std::path::{Component, Path, PathBuf, Prefix};

#[derive(Clone, Default)]
pub(super) struct Directory {
    host: Option<String>,
    pub(super) current: Option<PathBuf>,
}

impl Directory {
    pub(super) fn new(cwd: &Path) -> Self {
        let host = match cwd.components().next() {
            Some(Component::Prefix(prefix)) => match prefix.kind() {
                Prefix::UNC(host, _) | Prefix::VerbatimUNC(host, _) => {
                    host.to_str().map(str::to_owned)
                }
                _ => None,
            },
            _ => None,
        };
        Self {
            host,
            current: None,
        }
    }

    pub(super) fn report(&mut self, uri: &[u8]) {
        if let Some(path) = parse(uri, cfg!(windows), self.host.as_deref()) {
            self.current = Some(path);
        }
    }
}

pub(crate) fn decode(path: &str) -> Option<String> {
    let mut bytes = path.as_bytes();
    let mut result = Vec::with_capacity(bytes.len());
    while let Some((&b, rest)) = bytes.split_first() {
        bytes = rest;
        // Some shells print a literal percent. Only two hex digits form a byte.
        let value = if b == b'%'
            && let Some([a, b, ..]) = bytes.get(..2)
            && a.is_ascii_hexdigit()
            && b.is_ascii_hexdigit()
        {
            let hi = char::from(*a).to_digit(16)?;
            let lo = char::from(*b).to_digit(16)?;
            bytes = &bytes[2..];
            (hi * 16 + lo) as u8
        } else {
            b
        };
        if value == 0 {
            return None;
        }
        result.push(value);
    }
    String::from_utf8(result).ok()
}

fn parse(uri: &[u8], windows: bool, launch_host: Option<&str>) -> Option<PathBuf> {
    let rest = std::str::from_utf8(uri).ok()?.strip_prefix("file://")?;
    let (authority, encoded) = rest.split_at(rest.find('/')?);
    if authority.contains(['\0', '\\']) {
        return None;
    }
    let decoded = decode(encoded)?;
    let path = decoded.as_str();
    let same_host = |host: &str| {
        !host.is_empty()
            && !matches!(host, "?" | ".")
            && launch_host.is_some_and(|known| known.eq_ignore_ascii_case(host))
    };
    if path[1..].starts_with(['/', '\\']) {
        // A second slash may itself be percent encoded. Normalize mixed
        // separators before testing the host, without probing the filesystem.
        if !windows {
            return None;
        }
        let unc = path
            .strip_prefix("/\\\\")
            .map_or_else(|| path[2..].to_owned(), str::to_owned);
        let normalized = unc.replace('/', "\\");
        let (host, share) = normalized.split_once('\\')?;
        if !same_host(host) || share.is_empty() || share.starts_with('\\') {
            return None;
        }
        return Some(PathBuf::from(format!("\\\\{normalized}")));
    }
    if windows {
        let after = &path[1..];
        if let [letter, b':', rest @ ..] = after.as_bytes()
            && letter.is_ascii_alphabetic()
        {
            return matches!(rest.first(), Some(b'/' | b'\\')).then(|| PathBuf::from(after));
        }
        if same_host(authority) && !after.is_empty() {
            return Some(PathBuf::from(format!(
                "\\\\{authority}\\{}",
                after.replace('/', "\\")
            )));
        }
    }
    Some(PathBuf::from(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_percent_and_host_names_are_decoded_once() {
        let local = |uri: &str| parse(uri.as_bytes(), false, None);
        assert_eq!(
            local("file://my-mac/Users/a/%ED%95%9C%EA%B8%80%20test"),
            Some("/Users/a/한글 test".into())
        );
        assert_eq!(
            local("file:///tmp/50%+1/%2520"),
            Some("/tmp/50%+1/%20".into())
        );
        assert_eq!(local("file:///tmp/a;b"), Some("/tmp/a;b".into()));
        assert_eq!(local("file:///C:/name"), Some("/C:/name".into()));
        for uri in [
            "file://host",
            "file:///a%00b",
            "file:///a%ffb",
            "file:relative",
            "https://host/a",
        ] {
            assert!(local(uri).is_none(), "{uri:?}");
        }
    }

    #[test]
    fn windows_drives_and_the_original_share_keep_their_prefix() {
        let win = |uri: &str| parse(uri.as_bytes(), true, Some("storage"));
        assert_eq!(
            win("file:///C:/Users/me/repo"),
            Some("C:/Users/me/repo".into())
        );
        assert!(win("file:///C:relative").is_none());
        assert_eq!(
            win("file://storage/team/docs"),
            Some(r"\\storage\team\docs".into())
        );
        assert_eq!(
            win("file:///%5CStorage/team/docs"),
            Some(r"\\Storage\team\docs".into())
        );
        assert_eq!(
            win("file:///%5C%5Cstorage%5Cteam"),
            Some(r"\\storage\team".into())
        );
        assert_eq!(
            parse(
                b"file:////wsl.localhost/Ubuntu/home/dev",
                true,
                Some("wsl.localhost")
            ),
            Some(r"\\wsl.localhost\Ubuntu\home\dev".into())
        );
    }

    #[test]
    fn a_mixed_or_encoded_prefix_cannot_redirect_the_next_split_to_another_host() {
        for uri in [
            r"file:///\other\team",
            "file:////other/team",
            "file:///%5cother%5cteam",
            "file://host/%5Cother/team",
            "file:///%2Fother/team",
            "file:///%5c%5cother%5cteam",
            "file:////?/C:/repo",
            "file:////./pipe/name",
        ] {
            assert!(
                parse(uri.as_bytes(), true, Some("storage")).is_none(),
                "{uri:?}"
            );
            assert!(parse(uri.as_bytes(), false, None).is_none(), "{uri:?}");
        }
        let mut dir = Directory::default();
        dir.report(b"file:///tmp/good");
        dir.report(b"file:///%5Cother/team");
        dir.report(b"file:///bad%00name");
        assert_eq!(dir.current.as_deref(), Some(Path::new("/tmp/good")));
    }
}
