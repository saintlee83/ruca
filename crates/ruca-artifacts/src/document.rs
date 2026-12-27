//! A local administrator selects a file under the registered worktree. Readers only receive the saved bytes.
use super::{MAX_BYTES, bad};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use std::{
    io::{self, Read},
    path::{Component, Path},
};
pub fn read_document(root: &Path, file: &Path) -> io::Result<(String, &'static str, String)> {
    let relative = if file.is_absolute() {
        file.strip_prefix(root)
            .map_err(|_| bad("Select a file in this worktree"))?
    } else {
        file
    };
    let mut components = relative.components();
    let Some(Component::Normal(filename)) = components.next_back() else {
        return Err(bad("Select a document file"));
    };
    let filename = filename
        .to_str()
        .ok_or_else(|| bad("Document filename must be UTF-8"))?;
    let extension = Path::new(filename)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mime = match extension.as_str() {
        "md" | "markdown" => "text/markdown",
        "html" | "htm" => "text/html",
        _ => return Err(bad("Select a .md, .markdown, .html or .htm file")),
    };
    let mut dir = Dir::open_ambient_dir(root, cap_std::ambient_authority())?;
    for part in components {
        let Component::Normal(part) = part else {
            if part == Component::CurDir {
                continue;
            }
            return Err(bad("Invalid worktree document path"));
        };
        if part.eq_ignore_ascii_case(".git") {
            return Err(bad("Git metadata is outside the artifact document tree"));
        }
        dir = dir.open_dir_nofollow(part)?;
    }
    if !dir.symlink_metadata(filename)?.is_file() {
        return Err(bad("Select an ordinary document file"));
    }
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let f = dir.open_with(filename, &options)?;
    let meta = f.metadata()?;
    if !meta.is_file() || meta.len() > MAX_BYTES as u64 {
        return Err(bad("Select an ordinary document of at most 10 MiB"));
    }
    let mut data = Vec::new();
    f.take(MAX_BYTES as u64 + 1).read_to_end(&mut data)?;
    if data.len() > MAX_BYTES {
        return Err(bad("Document exceeds 10 MiB"));
    }
    Ok((
        filename.to_owned(),
        mime,
        String::from_utf8(data).map_err(|_| bad("Document must be valid UTF-8"))?,
    ))
}
