//! Tells what a tool made in a worktree, and makes again when it runs, from the files of the user.
//! Git ignores both. Only what is certain counts as made, by a name that nobody else uses or by a
//! mark of the tool: `dist`, `build`, a `target` of Maven or a `.log` can hold anything. So can a
//! folder with files that Git tracks or with a repository of its own. What someone put deeper into
//! such a folder is not told apart, so a deletion still names the folder.
use std::{
    collections::{BTreeSet, HashMap},
    fs::{self, File},
    io::Read,
    path::Path,
};

/// Folders that one tool names so, and keeps its cache in.
const CACHES: [&str; 14] = [
    "__pycache__",
    ".angular",
    ".dart_tool",
    ".gradle",
    ".mypy_cache",
    ".next",
    ".nuxt",
    ".nyc_output",
    ".parcel-cache",
    ".pytest_cache",
    ".ruff_cache",
    ".svelte-kit",
    ".tox",
    ".turbo",
];
/// What Cargo and the package managers put right into `target` and `node_modules`. Anything else
/// there was left by someone.
const OWN: [&str; 11] = [
    "CACHEDIR.TAG",
    ".rustc_info.json",
    ".rustdoc_fingerprint.json",
    ".future-incompat-report.json",
    ".package-lock.json",
    ".yarn-integrity",
    ".yarn-state.yml",
    ".modules.yaml",
    ".pnpm-workspace-state.json",
    ".pnpm-workspace-state-v1.json",
    ".DS_Store",
];
/// How the file `CACHEDIR.TAG` begins, see <https://bford.info/cachedir/>.
const TAG: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";

#[derive(Clone, Copy)]
enum Folder {
    Unknown,
    Cache,
    /// `target` or `node_modules`, where a file right in it can be the user's.
    Output,
}

fn folder(root: &Path, at: &str) -> Folder {
    let path = root.join(at);
    match at.rsplit('/').next().unwrap_or(at) {
        "target" => {
            let mut start = vec![];
            let tag = path.join("CACHEDIR.TAG");
            let plain = tag.symlink_metadata().is_ok_and(|tag| tag.is_file());
            let read = plain
                && File::open(tag)
                    .and_then(|tag| tag.take(TAG.len() as u64).read_to_end(&mut start))
                    .is_ok();
            if read && start == TAG && path.with_file_name("Cargo.toml").is_file() {
                Folder::Output
            } else {
                Folder::Unknown
            }
        }
        "node_modules" if path.with_file_name("package.json").is_file() => Folder::Output,
        name if CACHES.contains(&name) => Folder::Cache,
        _ => Folder::Unknown,
    }
}

fn file(name: &str) -> bool {
    matches!(name, ".DS_Store" | "Thumbs.db" | ".eslintcache")
        || [".pyc", ".tsbuildinfo"]
            .iter()
            .any(|end| name.len() > end.len() && name.ends_with(end))
}

/// The ignored files of the worktree at `root` that are the user's, and what tools made there,
/// with a slash after a folder. `names` are as Git lists them, where a slash at the end stands for
/// all that is in a folder, and `index` is what it has of the tracked ones.
pub(super) fn apart(root: &Path, names: Vec<String>, index: &[u8]) -> (Vec<String>, Vec<String>) {
    let rows = index.split(|b| *b == 0);
    let tracked = rows.filter_map(|row| row.splitn(2, |b| *b == b'\t').nth(1));
    let mut tracked: Vec<_> = tracked.collect();
    tracked.sort_unstable();
    let tracks = |folder: &str| {
        let first = tracked.partition_point(|name| *name < folder.as_bytes());
        (tracked.get(first)).is_some_and(|name| name.starts_with(folder.as_bytes()))
    };
    let mut folders = HashMap::new();
    let (mut own, mut made) = (vec![], BTreeSet::new());
    'names: for name in names {
        for (end, _) in name.match_indices('/') {
            let (at, rest) = (&name[..end], &name[end + 1..]);
            let kind = match folders.get(at) {
                Some(kind) => *kind,
                None => {
                    let kind = match folder(root, at) {
                        Folder::Unknown => Folder::Unknown,
                        _ if tracks(&format!("{at}/")) => Folder::Unknown,
                        // The deletion, for which every file is listed, looks for one itself.
                        _ if rest.is_empty() && holds_repository(&root.join(at)) => Folder::Unknown,
                        kind => kind,
                    };
                    folders.insert(at.to_owned(), kind);
                    kind
                }
            };
            match kind {
                Folder::Unknown => continue,
                Folder::Output
                    if !rest.is_empty() && !rest.contains('/') && !OWN.contains(&rest) =>
                {
                    own.push(name);
                }
                Folder::Output if rest.is_empty() => {
                    // One that cannot be read is not known.
                    match loose(&root.join(at)) {
                        Ok(files) => own.extend(files.iter().map(|file| format!("{at}/{file}"))),
                        Err(_) => own.push(name.clone()),
                    }
                    made.insert(name);
                }
                _ => drop(made.insert(format!("{at}/"))),
            }
            continue 'names;
        }
        let last = name.rsplit('/').next().unwrap_or(&name);
        if file(last) {
            made.insert(name);
        } else {
            own.push(name);
        }
    }
    (own, made.into_iter().collect())
}

/// Whether there is a repository or a worktree in `folder`, or may be, as part of it cannot be read.
fn holds_repository(folder: &Path) -> bool {
    let mut pending = vec![folder.to_owned()];
    while let Some(folder) = pending.pop() {
        let Ok(entries) = fs::read_dir(&folder) else {
            return true;
        };
        let mut parts = 0;
        for entry in entries {
            let Ok((entry, kind)) = entry.and_then(|e| e.file_type().map(|kind| (e, kind))) else {
                return true;
            };
            let name = entry.file_name();
            let is = |part: &&str| name.eq_ignore_ascii_case(part);
            if is(&".git") {
                return true;
            }
            parts += usize::from(["HEAD", "objects", "refs"].iter().any(is));
            if kind.is_dir() {
                pending.push(entry.path());
            }
        }
        if parts == 3 {
            return true;
        }
    }
    false
}

/// The files right in `folder` that its tool does not put there.
fn loose(folder: &Path) -> std::io::Result<Vec<String>> {
    let mut files = vec![];
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !entry.file_type()?.is_dir() && !OWN.contains(&&*name) {
            files.push(name);
        }
    }
    files.sort();
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    #[test]
    fn only_what_a_tool_certainly_made_is_apart_from_the_files_of_the_user() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let root = root.path();
        let write = |path: &str, text: &[u8]| {
            fs::create_dir_all(root.join(path).parent().unwrap())?;
            fs::write(root.join(path), text)
        };
        let tag = [TAG, b"\n# made by cargo\n"].concat();
        write("Cargo.toml", b"")?;
        write("target/CACHEDIR.TAG", &tag)?;
        write("target/debug/app", b"")?;
        // Such a mark, and no project of that tool beside it.
        write("moved/target/CACHEDIR.TAG", &tag)?;
        // Files that Git tracks, and repositories, in what is a tool's else.
        write("kept/package.json", b"{}")?;
        write("kept/node_modules/left/index.js", b"")?;
        write("deep/package.json", b"{}")?;
        write("deep/node_modules/left/work/.git", b"gitdir: /elsewhere")?;
        write("bare/.tox/a/HEAD", b"")?;
        write("bare/.tox/a/objects/b", b"")?;
        write("bare/.tox/a/refs/c", b"")?;
        write("web/package.json", b"{}")?;
        write("web/node_modules/left/index.js", b"")?;
        write("web/node_modules/mine.patch", b"")?;
        write("old/node_modules/left.js", b"")?;
        write("java/target/app.jar", b"")?;
        write("data/CACHEDIR.TAG", &tag)?;
        // Whole folders, as the review lists them.
        let rows = [
            ".env",
            "Target/",
            "data/",
            "java/target/",
            "moved/target/",
            "kept/node_modules/",
            "deep/node_modules/",
            "bare/.tox/",
            "old/node_modules/",
            "pkg/__pycache__/",
            "target/",
            "tool.pyc",
            ".pyc",
            "web/node_modules/",
            "dist/",
            "run.log",
        ];
        write("pkg/__pycache__/a.pyc", b"")?;
        let index = b"H 100644 0 0\tkept/a\0H 100644 0 0\tkept/node_modules/left/patched.js\0H 100644 0 0\ttarget.md\0";
        let (own, made) = apart(root, rows.map(str::to_owned).into(), index);
        assert_eq!(
            own,
            [
                ".env",
                "Target/",
                "data/",
                "java/target/",
                "moved/target/",
                "kept/node_modules/",
                "deep/node_modules/",
                "bare/.tox/",
                "old/node_modules/",
                ".pyc",
                "web/node_modules/mine.patch",
                "dist/",
                "run.log",
            ]
        );
        let all = [
            "pkg/__pycache__/",
            "target/",
            "tool.pyc",
            "web/node_modules/",
        ];
        assert_eq!(made, all);
        // Every file, as the confirmation reads them.
        let files = [
            "java/target/app.jar",
            "kept/node_modules/left/index.js",
            "target/CACHEDIR.TAG",
            "target/debug/app",
            "target/debug/notes.txt",
            "target/notes.txt",
            "web/node_modules/left/index.js",
            "web/node_modules/mine.patch",
        ];
        let (own, made) = apart(root, files.map(str::to_owned).into(), index);
        assert_eq!(
            own,
            [
                "java/target/app.jar",
                "kept/node_modules/left/index.js",
                "target/notes.txt",
                "web/node_modules/mine.patch"
            ]
        );
        assert_eq!(made, ["target/", "web/node_modules/"]);
        Ok(())
    }
}
