//! The files of a clipboard, and whether its text says anything beside them.
use std::{collections::HashSet, path::PathBuf};
use unicode_normalization::UnicodeNormalization;

/// The file a `file:` address names. Another scheme or host is not on this disk.
fn address(line: &str) -> Option<PathBuf> {
    let url = url::Url::parse(line)
        .ok()
        .filter(|url| url.scheme() == "file")?;
    url.to_file_path().ok()
}

/// Reads a `text/uri-list`, or what GNOME's file manager copies, whose first line is the command.
/// Whether that says to cut does not matter: a paste never moves. Nothing if any entry is not a
/// file here, as part of a selection would go unnoticed.
#[cfg(any(target_os = "linux", all(test, unix)))]
pub(super) fn listed(bytes: &[u8]) -> Option<Vec<PathBuf>> {
    let lines = std::str::from_utf8(bytes).ok()?.lines().map(str::trim);
    lines
        .enumerate()
        .filter(|(at, line)| {
            !(line.is_empty()
                || line.starts_with('#')
                || *at == 0 && ["copy", "cut"].contains(line))
        })
        .map(|(_, line)| address(line))
        .collect()
}

/// Whether `text` is nothing but `files` in words, as file managers add it: each line the name,
/// the path or the address of one. Any other text is what the user copied.
pub(super) fn only_names(text: &str, files: &[PathBuf]) -> bool {
    // The Finder writes a colon as a slash, and the names on a Mac's disk can be decomposed.
    let plain = |line: &str| -> String { line.trim().replace(':', "/").nfc().collect() };
    let mut known = HashSet::new();
    for file in files {
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        for form in [name, file.to_string_lossy()] {
            known.extend(form.split(['\n', '\r']).map(plain));
        }
    }
    let named = |line: &str| match address(line.trim()) {
        Some(file) => known.contains(&plain(&file.to_string_lossy())),
        None => line.trim().is_empty() || known.contains(&plain(line)),
    };
    if text.split(['\n', '\r']).all(named) {
        return true;
    }
    // It can also be the name the Finder shows, without its ending or in the user's language.
    #[cfg(target_os = "macos")]
    if let Some(first) = files.first() {
        return plain(text) == plain(&super::macos::shown_name(first));
    }
    false
}

// The addresses of files have a drive letter on Windows, which gives no files yet.
#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn only_text_that_names_the_copied_files_gives_way_to_them() {
        let files = [
            "/w/It's a note.md",
            "/w/\u{1112}\u{1161}\u{11ab}.txt",
            "/w/one\ntwo",
            "/w/9:41.png",
            "/w/100%.txt",
        ]
        .map(PathBuf::from);
        for text in [
            "It's a note.md",
            "\u{d55c}.txt",
            "/w/It's a note.md\n/w/\u{d55c}.txt\n",
            "file:///w/It's%20a%20note.md\r\nfile:///w/%ED%95%9C.txt",
            "one\ntwo",
            "9/41.png",
            "100%.txt\nfile:///w/100%25.txt",
        ] {
            assert!(only_names(text, &files), "{text}");
        }
        for text in [
            "It's a note.md and more",
            "It's a note.md\nBuy milk",
            "/other/It's a note.md",
            "https://example.org/It's a note.md",
            "file:///other/\u{d55c}.txt",
            "file://host/w/100%25.txt",
            "one\ntwo\nthree",
        ] {
            assert!(!only_names(text, &files), "{text}");
        }
        assert!(!only_names("note.md", &[]));
    }

    #[test]
    fn a_list_of_addresses_is_taken_whole_or_not_at_all() {
        let list =
            "# from a file manager\r\nfile:///w/a%20b.txt\r\nfile://localhost/w/%ED%95%9C%0A\r\n";
        let files = ["/w/a b.txt", "/w/\u{d55c}\n"].map(PathBuf::from);
        assert_eq!(listed(list.as_bytes()).unwrap(), files);
        for command in ["copy", "cut"] {
            let gnome = format!("{command}\nfile:///w/copy");
            assert_eq!(
                listed(gnome.as_bytes()).unwrap(),
                [PathBuf::from("/w/copy")]
            );
        }
        for bad in [
            "file:///w/a\nsftp://host/w/b",
            "file:///w/a\ntrash:///b",
            "file://server/share/a",
            "https://example.org/",
            "file:///w/a\ncopy",
            "/w/a",
        ] {
            assert_eq!(listed(bad.as_bytes()), None, "{bad}");
        }
        assert_eq!(listed(b"file:///w/\xff"), None);
        assert_eq!(listed(b""), Some(vec![]));
    }
}
