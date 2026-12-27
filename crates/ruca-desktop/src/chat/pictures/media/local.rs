//! Only explicit @ references outside code and links can become local
//! previews. Keep each lookup under the open workspace directory handle.

use crate::terminal::LinkWorkspace;
use cap_fs_ext::{DirExt, FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use eframe::egui;
use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use ruca_workspace::spelling;
use std::{
    io::{self, Read},
    path::{Component, Path, PathBuf},
    sync::{Arc, LazyLock},
};

const PER_MESSAGE: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Image,
    Text,
}

pub(super) fn kind(path: &Path) -> Option<Kind> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp" | "tiff" | "tif" | "ico" => {
            Some(Kind::Image)
        }
        "txt" | "md" | "mdx" | "markdown" | "rst" | "log" | "csv" | "tsv" | "json" | "jsonl"
        | "jsonc" | "toml" | "yaml" | "yml" | "ini" | "conf" | "cfg" | "xml" | "html" | "css"
        | "scss" | "sql" | "diff" | "patch" | "rs" | "go" | "py" | "rb" | "swift" | "java"
        | "kt" | "c" | "cpp" | "h" | "hpp" | "cs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "sh"
        | "zsh" | "bash" => Some(Kind::Text),
        _ => None,
    }
}

type Targets = Arc<Vec<String>>;
#[derive(Default)]
struct Scanner;
impl egui::cache::ComputerMut<&str, Targets> for Scanner {
    fn compute(&mut self, body: &str) -> Targets {
        Arc::new(scan(body))
    }
}

pub(super) fn references(ui: &egui::Ui, body: &str) -> Targets {
    ui.memory_mut(|m| {
        m.caches
            .cache::<egui::cache::FrameCache<Targets, Scanner>>()
            .get(body)
    })
}

fn scan(body: &str) -> Vec<String> {
    static TOKEN: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r#"@(?:"([^"\r\n]+)"|'([^'\r\n]+)'|([^\s"'<>\x60]+))"#)
            .expect("static attachment reference pattern")
    });
    let mut paths = vec![];
    let mut hidden = 0usize;
    for (event, range) in Parser::new(body).into_offset_iter() {
        match event {
            Event::Start(
                Tag::CodeBlock(_) | Tag::Image { .. } | Tag::Link { .. } | Tag::HtmlBlock,
            ) => hidden += 1,
            Event::End(TagEnd::CodeBlock | TagEnd::Image | TagEnd::Link | TagEnd::HtmlBlock) => {
                hidden = hidden.saturating_sub(1)
            }
            Event::Text(_) if hidden == 0 => {
                for found in TOKEN.captures_iter(&body[range.clone()]) {
                    let at = range.start + found.get(0).unwrap().start();
                    if body[..at]
                        .chars()
                        .next_back()
                        .is_some_and(|c| !c.is_whitespace())
                    {
                        continue;
                    }
                    let raw = found.get(1).or_else(|| found.get(2)).map_or_else(
                        || found[3].trim_end_matches([',', '.', ';', ')', ']', '!', '?']),
                        |m| m.as_str(),
                    );
                    if raw.len() > 2048
                        || kind(Path::new(raw)).is_none()
                        || paths.iter().any(|p| p == raw)
                    {
                        continue;
                    }
                    paths.push(raw.to_owned());
                    if paths.len() >= PER_MESSAGE {
                        return paths;
                    }
                }
            }
            _ => {}
        }
    }
    paths
}

#[derive(Default)]
struct Inside;
impl egui::cache::ComputerMut<(&Path, &str), Option<PathBuf>> for Inside {
    fn compute(&mut self, (workspace, name): (&Path, &str)) -> Option<PathBuf> {
        relative(workspace, name)
    }
}

/// [`relative`] for a message that is drawn. It asks the disk for a workspace that is spelled in
/// another way, which is not to be done again for each frame.
pub(super) fn shown(ctx: &egui::Context, workspace: &Path, name: &str) -> Option<PathBuf> {
    ctx.memory_mut(|m| {
        m.caches
            .cache::<egui::cache::FrameCache<Option<PathBuf>, Inside>>()
            .get((workspace, name))
    })
}

/// Do not probe the filesystem for a path outside the workspace.
fn relative(workspace: &Path, name: &str) -> Option<PathBuf> {
    if name.is_empty()
        || name.starts_with("//")
        || name.starts_with(r"\\")
        || name.chars().any(char::is_control)
    {
        return None;
    }
    let file = Path::new(name);
    let relative = if file.is_absolute() {
        &spelling::within(workspace, file)?
    } else {
        file
    };
    let mut path = PathBuf::new();
    for component in relative.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => {
                let value = part.to_str()?;
                if spelling::is_git(part)
                    || value.contains([':', '\\'])
                    || value.ends_with(['.', ' '])
                {
                    return None;
                }
                path.push(part);
            }
            _ => return None,
        }
    }
    kind(&path)?;
    Some(path)
}

fn denied() -> io::Error {
    io::Error::other("Choose a regular file in this workspace.")
}

/// Resolve every directory and the final file without following links. The
/// immutable capability is cloned by the UI before dispatch to the worker.
pub(in crate::chat) fn regular(root: &Dir, path: &Path) -> io::Result<cap_std::fs::File> {
    let mut parent = root.try_clone()?;
    let mut parts = path.components().peekable();
    let leaf = loop {
        let Some(Component::Normal(part)) = parts.next() else {
            return Err(denied());
        };
        if spelling::is_git(part) {
            return Err(denied());
        }
        if parts.peek().is_none() {
            break part;
        }
        parent = parent.open_dir_nofollow(part)?;
    };
    if !parent.symlink_metadata(leaf)?.is_file() {
        return Err(denied());
    }
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    cap_std::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
    let file = parent.open_with(leaf, &options)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err(denied());
    }
    Ok(file)
}

pub(in crate::chat) fn read(root: &Dir, path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let file = regular(root, path)?;
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub(super) fn root(workspace: Option<LinkWorkspace<'_>>) -> io::Result<Dir> {
    workspace.ok_or_else(denied)?.root.try_clone()
}

#[test]
fn explicit_references_respect_quotes_links_code_and_workspace_boundaries() {
    let sample = "See @src/lib.rs, @\"자료/한 글.md\" @'file photo.png'\n\
        normal@email.md @src/lib.rs [@link.rs](https://example.invalid)\n\
        \x60@inline.txt\x60\n\n\x60\x60\x60txt\n@fenced.log\n\x60\x60\x60\n";
    assert_eq!(
        scan(sample),
        ["src/lib.rs", "자료/한 글.md", "file photo.png"]
    );
    let root = Path::new("workspace");
    for name in [
        "../other.txt",
        "/outside/a.txt",
        "//server/share/a.txt",
        r"\\server\a.txt",
        "file:///tmp/a.txt",
        "https://host/a.jpg",
        "data:text/plain,x.txt",
        "docs/../file.txt",
        ".git/config.txt",
        "bad:name.txt",
        "escape\0.rs",
    ] {
        assert!(relative(root, name).is_none(), "{name}");
    }
    assert_eq!(
        relative(root, "./docs/notes.txt").unwrap(),
        Path::new("docs/notes.txt")
    );
    assert_eq!(scan(&"@a.png ".repeat(100)).len(), 1);
    let many = (0..70).map(|i| format!("@{i}.txt ")).collect::<String>();
    assert_eq!(scan(&many).len(), PER_MESSAGE);
}

#[cfg(unix)]
#[test]
fn actual_reads_reject_symlinks_hard_links_and_parent_replacement() -> io::Result<()> {
    use std::{fs, os::unix::fs::symlink};
    let root = tempfile::tempdir()?;
    let workspace = root.path().join("workspace");
    fs::create_dir(&workspace)?;
    let outside = root.path().join("outside.txt");
    fs::write(&outside, "not in the chat")?;
    let files = Dir::open_ambient_dir(&workspace, cap_std::ambient_authority())?;
    fs::create_dir(workspace.join("sub"))?;
    fs::write(workspace.join("sub/a.txt"), "sample")?;
    assert_eq!(read(&files, Path::new("sub/a.txt"), 3)?, b"samp");
    if cfg!(target_os = "macos") {
        // An agent can spell the folder in another way than the disk.
        let folder = workspace.to_str().unwrap().to_uppercase();
        let (ctx, name) = (egui::Context::default(), format!("{folder}/sub/a.txt"));
        let found = || shown(&ctx, &workspace, &name);
        assert_eq!(found().as_deref(), Some(Path::new("sub/a.txt")));
        // The next frame does not ask the disk again.
        let away = root.path().join("away");
        fs::rename(&workspace, &away)?;
        assert_eq!(relative(&workspace, &name), None);
        assert_eq!(found().as_deref(), Some(Path::new("sub/a.txt")));
        fs::rename(&away, &workspace)?;
    }
    symlink(&outside, workspace.join("alias.txt"))?;
    fs::hard_link(&outside, workspace.join("hard.txt"))?;
    fs::rename(workspace.join("sub"), workspace.join("moved"))?;
    symlink(root.path(), workspace.join("sub"))?;
    for name in ["alias.txt", "hard.txt", "sub/outside.txt", "../outside.txt"] {
        assert!(read(&files, Path::new(name), 256).is_err(), "{name}");
    }
    Ok(())
}
