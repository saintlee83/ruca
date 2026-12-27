//! Links that a program gives its text with OSC 8. What the text says and where it leads can
//! differ, so the target is told before it opens.
use super::{Position, Scope, positive};
use crate::chat::{details::host_name, hidden};
use crate::terminal::{Link, Screen};
use std::ops::Range;
use std::path::{Path, PathBuf};
use url::Url;

/// The columns of the link at a cell, and its target in the program's words.
pub(in crate::terminal) fn given(
    screen: &Screen,
    row: u16,
    column: u16,
) -> Option<(Range<usize>, String)> {
    let uri = screen.link(row, column)?;
    let same = |column: &u16| screen.link(row, *column) == Some(uri);
    let before = (0..column).rev().take_while(same).count();
    let after = (column..screen.size().1.get()).take_while(same).count();
    let column = usize::from(column);
    Some((column - before..column + after, uri.to_owned()))
}

/// What opens for a target: a web address, or a path of this machine in a workspace. Printed
/// text leads to no other kind either. Without a scope only web addresses do.
pub(in crate::terminal) fn target(uri: &str, scope: Option<&Scope>) -> Option<Link> {
    let mut url = Url::parse(uri).ok()?;
    match url.scheme() {
        "http" | "https" => Some(Link::Url(url.into())),
        "file" => {
            let scope = scope?;
            let named = url.host_str().map(str::to_owned);
            // `ls --hyperlink` names the machine in the address of a file.
            let ours = |host: String| host_name().is_ok_and(|us| us.eq_ignore_ascii_case(&host));
            if !named.is_none_or(ours) {
                return None;
            }
            // `to_file_path` takes no other name.
            url.set_host(Some("localhost")).ok()?;
            let path = url.to_file_path().ok()?;
            let path = path.to_str()?;
            match url.fragment().and_then(position) {
                None => scope.resolve(path),
                at => scope.find(path, at),
            }
        }
        _ => None,
    }
}

/// `L12`, `L12C3` or `12`, as editors and `rg --hyperlink-format` name a place.
fn position(fragment: &str) -> Option<Position> {
    let number = |text: &str| {
        let digits = text.bytes().take_while(u8::is_ascii_digit).count();
        positive(&text[..digits])
    };
    let text = fragment.strip_prefix('L').unwrap_or(fragment);
    let column = text.split_once('C').and_then(|(_, column)| number(column));
    Position::from_one_based(number(text)?, column)
}

/// Where a link leads, for the user to read, with what would hide in it. The start of an address
/// says whose it is, but for a name before an `@`: that can look like the host, and push it out of
/// sight. The end of a path says what opens.
pub(in crate::terminal) fn told(link: &Link) -> String {
    const MOST: usize = 300;
    let line = |path: std::path::Display, at: Option<Position>| match at {
        Some(at) => format!("{path}:{}", at.line),
        None => path.to_string(),
    };
    let text = match link {
        Link::Url(url) => Url::parse(url).map_or_else(
            |_| url.clone(),
            |mut url| {
                let _ = url.set_username("");
                let _ = url.set_password(None);
                url.into()
            },
        ),
        Link::File(file) => line(file.path.display(), file.position),
        Link::Place(place) => {
            // Without the separator that an empty path would leave at the end.
            let path: PathBuf = place
                .workspace
                .join(&place.source.path)
                .components()
                .collect();
            line(path.display(), place.source.position)
        }
    };
    let text = hidden::reveal(&text);
    let over = text.chars().count().saturating_sub(MOST);
    let byte = |at| {
        text.char_indices()
            .nth(at)
            .map_or(text.len(), |(byte, _)| byte)
    };
    match link {
        _ if over == 0 => text,
        Link::Url(_) => format!("{}…", &text[..byte(MOST)]),
        _ => format!("…{}", &text[byte(over)..]),
    }
}

/// What a click does besides opening a file here: `here` is the pane's workspace.
pub(in crate::terminal) fn note(link: &Link, here: &Path) -> Option<String> {
    let Link::Place(place) = link else {
        return None;
    };
    let name = place.workspace.file_name().unwrap_or_default().display();
    Some(match (place.folder, place.workspace == here) {
        (true, true) => "Shows this folder in the Explorer".into(),
        (true, false) => format!("Shows this folder in the workspace {name}"),
        (false, _) => format!("Opens in the workspace {name}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroU16;

    // Its names and folders are those of Unix.
    #[cfg(unix)]
    #[test]
    fn a_program_s_link_opens_what_printed_text_can_and_nothing_else() -> std::io::Result<()> {
        use super::super::tests::{file, scope, workspace};
        workspace(&["src/한 a.rs", "b.rs:7"], |w| {
            let root = Url::from_file_path(w.path).unwrap();
            let path = root.path();
            let scope = scope(w, w.path);
            let open = |uri: &str| target(uri, Some(&scope));
            for (uri, shown) in [
                ("https://example.org/a;b?c#d", "https://example.org/a;b?c#d"),
                // The address is told and opened as a browser reads it.
                (
                    "HTTPS://Exam\u{440}le.org/\u{202e}x",
                    "https://xn--examle-erf.org/%E2%80%AEx",
                ),
            ] {
                assert_eq!(open(uri), Some(Link::Url(shown.into())));
                assert_eq!(told(&open(uri).unwrap()), shown);
            }
            let named = format!("http://github.com:{}@evil.example/", "a".repeat(400));
            assert_eq!(open(&named), Some(Link::Url(named.clone())));
            assert_eq!(told(&open(&named).unwrap()), "http://evil.example/");
            let host = host_name().unwrap();
            let name = "src/%ED%95%9C%20a.rs";
            for (uri, line, column) in [
                (format!("file://{path}/{name}"), 0, 0),
                (format!("file://localhost{path}/{name}"), 0, 0),
                (format!("file://{}{path}/{name}", host.to_uppercase()), 0, 0),
                (format!("file://{path}/{name}:12:3"), 12, 3),
                (format!("file://{path}/{name}#L12C3"), 12, 3),
                (format!("file://{path}/{name}#L12-L20"), 12, 1),
                (format!("file://{path}/{name}#12"), 12, 1),
                (format!("file://{path}/{name}#top"), 0, 0),
            ] {
                assert_eq!(open(&uri), Some(file("src/한 a.rs", line, column)), "{uri}");
                // Files take the command key, as printed ones do.
                assert_eq!(target(&uri, None), None);
            }
            let at = open(&format!("file://{path}/{name}#L12C3")).unwrap();
            assert_eq!(told(&at), "src/한 a.rs:12");
            assert_eq!(
                open(&format!("file://{path}/b.rs:7")),
                Some(file("b.rs:7", 0, 0))
            );
            for (uri, folder, note) in [
                (
                    format!("file://{path}/src/"),
                    "src",
                    "Shows this folder in the Explorer",
                ),
                (
                    format!("file://{path}"),
                    "",
                    "Shows this folder in the Explorer",
                ),
            ] {
                let link = open(&uri).unwrap();
                let full = w.path.join(folder);
                assert_eq!(told(&link), full.to_str().unwrap().trim_end_matches('/'));
                assert_eq!(super::note(&link, w.path).as_deref(), Some(note));
                let elsewhere = super::note(&link, Path::new("/elsewhere")).unwrap();
                let name = w.path.file_name().unwrap().display();
                assert_eq!(
                    elsewhere,
                    format!("Shows this folder in the workspace {name}")
                );
            }
            let there = Link::Place(super::super::Place {
                workspace: w.path.join("there"),
                source: super::super::Source {
                    path: "a.rs".into(),
                    position: Position::from_one_based(3, None),
                },
                folder: false,
            });
            assert_eq!(told(&there), format!("{}/there/a.rs:3", w.path.display()));
            let note = super::note(&there, w.path).unwrap();
            assert_eq!(note, "Opens in the workspace there");
            for uri in [
                format!("file://{path}/missing.rs"),
                format!("file://{path}/../outside.rs"),
                format!("file://{path}/src#L3"),
                format!("file://not-{host}{path}/{name}"),
                format!("vscode://file{path}/{name}"),
                "file:///etc/passwd".into(),
                "file:///etc/pass%00wd".into(),
                "javascript:alert(1)".into(),
                "data:text/html,x".into(),
                "mailto:a@example.org".into(),
                "ruca://open".into(),
                "b.rs".into(),
                "https://".into(),
                String::new(),
            ] {
                assert_eq!(open(&uri), None, "{uri}");
            }
            let long = open(&format!("https://example.org/{}", "a".repeat(3000))).unwrap();
            assert_eq!(told(&long).chars().count(), 301);
            assert!(told(&long).starts_with("https://example.org/a"));
            // Of a path the name of the file stays, and nothing hides in it.
            let named = |path: String| {
                told(&Link::File(super::super::Source {
                    path: path.into(),
                    position: Position::from_one_based(3, None),
                }))
            };
            let deep = named(format!("{}/evil.rs", "한/".repeat(400)));
            assert!(deep.starts_with('…') && deep.ends_with("/evil.rs:3"));
            assert_eq!(deep.chars().count(), 301);
            assert_eq!(
                named("ma\u{200b}in\u{202e}sr.rs".into()),
                "ma⟨U+200B⟩in⟨U+202E⟩sr.rs:3"
            );
        })
    }

    #[test]
    fn a_link_reaches_as_far_as_its_target_is_the_same() {
        let n = |size| NonZeroU16::new(size).unwrap();
        let mut parser = ruca_terminal::Parser::new(n(2), n(12), 0);
        parser.process(
            "ab\x1b]8;;https://a.example\x07한\x1b[1mc\x1b]8;;https://b.example\x07d\x1b]8;;\x07e"
                .as_bytes(),
        );
        let at = |column| given(parser.screen(), 0, column);
        let first = Some((2..5, "https://a.example".to_owned()));
        for column in 2..5 {
            assert_eq!(at(column), first, "{column}");
        }
        assert_eq!(at(5), Some((5..6, "https://b.example".to_owned())));
        for column in [0, 1, 6, 11, 40] {
            assert_eq!(at(column), None);
        }
    }
}
