//! Keep Git pathnames inside a Windows workspace. No alternate streams,
//! short-name aliases, devices or traversal through Win32 normalization.
use std::io;

pub(super) fn check(path: &[u8]) -> io::Result<()> {
    let bad =
        || crate::invalid("A Git path is not a safe Windows file name. Rewind the chat alone.");
    let text = std::str::from_utf8(path).map_err(|_| bad())?;
    for name in text.split('/') {
        let stem = name
            .split('.')
            .next()
            .unwrap_or("")
            .trim_end()
            .to_ascii_uppercase();
        let device = ["COM", "LPT"].into_iter().any(|prefix| {
            stem.strip_prefix(prefix)
                .is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
        });
        if name.is_empty()
            || name.ends_with([' ', '.'])
            || name.contains(['\\', ':', '*', '?', '<', '>', '|', '"'])
            || name.contains(char::is_control)
            || name.eq_ignore_ascii_case(".git")
            || stem
                .rsplit_once('~')
                .is_some_and(|(_, n)| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
            || name.to_ascii_lowercase().starts_with("git~")
            || name.to_ascii_lowercase().starts_with(".git~")
            || matches!(
                stem.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            )
            || device
        {
            return Err(bad());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_git_paths_have_no_device_stream_or_traversal_alias() {
        for path in [
            "dir/name.ext",
            ".github/workflows/build.yml",
            "src/한글.rs",
            "my notes.txt",
        ] {
            assert!(check(path.as_bytes()).is_ok(), "{path}");
        }
        for path in [
            "",
            "a/",
            "c:/x",
            "../x",
            "a/..",
            "x/.GiT/config",
            "GIT~1/config",
            "PROJECT~1/file.txt",
            "x:payload",
            "dir\\file",
            "NUL",
            "com1.txt",
            "LPT¹",
            "/abs",
            "x./a",
            "a./..",
            "x /y",
            "a\0b",
        ] {
            assert!(check(path.as_bytes()).is_err(), "{path}");
        }
        assert!(check(&[0xff]).is_err());
    }
}
