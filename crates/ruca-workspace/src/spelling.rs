//! One file by several names. macOS and Windows find a file in any letter case, and macOS also
//! with its Hangul and accents in one character or in parts, whichever way the disk keeps them.
//! Git compares names byte by byte. So a name from the disk and one from Git, an agent or the
//! user can differ and still be one file. Only the disk can tell: on another volume they are two.
use crate::{canonical_path, comparison};
use std::{
    cell::LazyCell,
    collections::{HashMap, HashSet},
    ffi::{OsStr, OsString},
    fs,
    io::{self, BufRead, BufReader},
    path::{Component, Path, PathBuf},
    process::Stdio,
};
use unicode_normalization::{UnicodeNormalization, is_nfc};

/// Whether a disk here can find one file by several names.
const FOLDS: bool = cfg!(any(target_os = "macos", windows));

/// On macOS Git composes the names it is given and those it reads from the disk. With this it
/// takes them as they are, and finds the file whose name was committed in parts.
pub(crate) const AS_NAMED: &str = "core.precomposeunicode=false";

/// A name as Git reads it from the disk.
pub fn composed(name: &str) -> String {
    if cfg!(target_os = "macos") {
        name.nfc().collect()
    } else {
        name.to_owned()
    }
}

/// Whether Git would compose this name, and miss the file that it has under it.
pub fn in_parts(path: &Path) -> bool {
    cfg!(target_os = "macos") && path.to_str().is_some_and(|name| !is_nfc(name))
}

/// Whether a setting is on. `git init` turns these on that fit the disk, so a repository that was
/// made elsewhere can be without them.
fn is_set(worktree: &Path, setting: &str) -> bool {
    let mut git = comparison::command(worktree);
    let set = git
        .args(["config", "--type=bool", "--get", setting])
        .output();
    set.is_ok_and(|set| set.stdout.starts_with(b"true"))
}

/// Whether Git composes the names that it reads from the disk here.
pub fn composes(worktree: &Path) -> bool {
    cfg!(target_os = "macos") && is_set(worktree, "core.precomposeunicode")
}

/// Whether a disk can take this name for `.git`, as Git itself guards it: HFS+ on macOS takes no
/// notice of characters that are not seen, and Windows has a short name for the folder and takes
/// it with dots, spaces or a stream after it.
pub fn is_git(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    if cfg!(target_os = "macos") {
        let unseen = |c| matches!(c, '\u{200c}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{206a}'..='\u{206f}' | '\u{feff}');
        return name.replace(unseen, "").eq_ignore_ascii_case(".git");
    }
    if cfg!(windows) {
        let name = name.split(':').next().unwrap_or_default();
        let name = name.trim_end_matches(['.', ' ']);
        return name.eq_ignore_ascii_case(".git") || name.eq_ignore_ascii_case("git~1");
    }
    name.eq_ignore_ascii_case(".git")
}

/// Equal for names that can be one file, which the disk then has to confirm.
fn folded(name: &str) -> String {
    if name.is_ascii() {
        return name.to_ascii_lowercase();
    }
    // There and back, as `ß` is `SS` and `ς` is `Σ` to the disk of a Mac.
    let upper = name.nfd().flat_map(char::to_lowercase);
    let upper = upper.flat_map(char::to_uppercase);
    upper.flat_map(char::to_lowercase).nfd().collect()
}

pub(crate) fn key(path: &Path) -> String {
    let names: Vec<_> = path.iter().map(|n| folded(&n.to_string_lossy())).collect();
    names.join("/")
}

/// `path` of the folder `root` as the disk spells it. What is not there keeps its name, in the
/// folder as the disk spells that.
pub fn on_disk(root: &Path, path: &Path) -> PathBuf {
    find(root, path, &mut Listed::new())
}

/// [`on_disk`] for each of many paths, which reads a folder once for all links in it.
pub fn all_on_disk<'a>(
    root: &'a Path,
    paths: impl Iterator<Item = &'a Path> + 'a,
) -> impl Iterator<Item = PathBuf> + 'a {
    let mut listed = Listed::new();
    paths.map(move |path| find(root, path, &mut listed))
}

/// The entries of each folder that was read, by their folded names. None for two that are alike.
type Listed = HashMap<PathBuf, HashMap<String, Option<OsString>>>;

fn find(root: &Path, path: &Path, listed: &mut Listed) -> PathBuf {
    let plain = path.components().all(|c| matches!(c, Component::Normal(_)));
    let (true, Some(folder), Some(name)) = (FOLDS && plain, path.parent(), path.file_name()) else {
        return path.to_owned();
    };
    let real = |path: &Path| inside(root, &canonical_path(&root.join(path)).ok()?);
    let found = fs::symlink_metadata(root.join(path));
    if found.as_ref().is_ok_and(|found| !found.is_symlink())
        && let Some(real) = real(path)
        && key(&real) == key(path)
    {
        return real;
    }
    let folder = find(root, folder, listed);
    // A link is not followed, wherever it leads: its folder has its name.
    if found.is_ok() && real(&folder).is_some() {
        let names = listed.entry(folder.clone()).or_insert_with(|| {
            let mut names = HashMap::new();
            for entry in fs::read_dir(root.join(&folder))
                .into_iter()
                .flatten()
                .flatten()
            {
                let name = entry.file_name();
                let alike = names.entry(folded(&name.to_string_lossy()));
                alike.and_modify(|name| *name = None).or_insert(Some(name));
            }
            names
        });
        if let Some(Some(only)) = names.get(&folded(&name.to_string_lossy())) {
            return folder.join(only);
        }
    }
    folder.join(name)
}

fn inside(root: &Path, real: &Path) -> Option<PathBuf> {
    if let Ok(inside) = real.strip_prefix(root) {
        return Some(inside.to_owned());
    }
    let root = canonical_path(root).ok()?;
    real.strip_prefix(root).ok().map(Path::to_owned)
}

/// Whether both paths of the folder `root` are one file or folder.
pub fn one_file(root: &Path, one: &Path, other: &Path) -> bool {
    if one == other {
        return true;
    }
    if !FOLDS || key(one) != key(other) {
        return false;
    }
    // shortcut: reads a link's folder for each pair, keep the list between them once a folder with
    // thousands of links that Git spells in another way is slow.
    let mut listed = Listed::new();
    let (one, other) = (find(root, one, &mut listed), find(root, other, &mut listed));
    let gone = |path: &Path| fs::symlink_metadata(root.join(path)).is_err();
    let name = |path: &Path| composed(&path.to_string_lossy());
    // The disk says nothing of a file that is gone, and Git on macOS composes either name.
    one == other || gone(&one) && gone(&other) && name(&one) == name(&other)
}

/// The rest of `path` below the folder `root`, which can be spelled in another way in it.
pub fn within(root: &Path, path: &Path) -> Option<PathBuf> {
    if let Ok(rest) = path.strip_prefix(root) {
        return Some(rest.to_owned());
    }
    if !FOLDS {
        return None;
    }
    let mut parts = path.components();
    let above: PathBuf = parts.by_ref().take(root.components().count()).collect();
    // Nothing else outside of the folder is looked for on the disk.
    let same =
        key(&above) == key(root) && canonical_path(&above).ok()? == canonical_path(root).ok()?;
    same.then(|| parts.as_path().to_owned())
}

/// The name that Git's index has for each path, a file or a folder with files in it. None for
/// what is not in there, and on Linux, where only the path itself could be its name. On Windows
/// Git takes a file in another letter case for a new one, and the one it has for deleted, unless
/// it folds that case itself.
pub fn in_index(worktree: &Path, paths: &[impl AsRef<Path>]) -> io::Result<Vec<Option<PathBuf>>> {
    let mut found: Vec<Option<PathBuf>> = vec![None; paths.len()];
    if !FOLDS || paths.is_empty() {
        return Ok(found);
    }
    let mut wanted: HashMap<String, Vec<usize>> = HashMap::new();
    for (at, path) in paths.iter().enumerate() {
        wanted.entry(key(path.as_ref())).or_default().push(at);
    }
    let folds = LazyCell::new(|| is_set(worktree, "core.ignorecase"));
    let same = |name: &Path, path: &Path| {
        let told = || path.to_string_lossy().replace('\\', "/");
        let plain = || told().eq_ignore_ascii_case(&name.to_string_lossy());
        one_file(worktree, name, path) && (cfg!(not(windows)) || plain() && *folds)
    };
    let mut git = comparison::command(worktree);
    git.args(["-c", AS_NAMED, "ls-files", "-z"]);
    let mut child = git.stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let mut exact = 0;
    // The files of a folder follow each other, and the disk is asked for it once.
    let mut asked: Vec<PathBuf> = vec![PathBuf::new(); paths.len()];
    let names = BufReader::new(child.stdout.take().expect("piped above")).split(0);
    for name in names {
        let Ok(name) = String::from_utf8(name?) else {
            continue;
        };
        let folded = folded(&name);
        let ends = folded.match_indices('/').map(|(at, _)| at);
        for (depth, end) in ends.chain([folded.len()]).enumerate() {
            let Some(places) = wanted.get(&folded[..end]) else {
                continue;
            };
            let end = name.match_indices('/').nth(depth);
            let name = Path::new(&name[..end.map_or(name.len(), |(at, _)| at)]);
            for &at in places {
                let path = paths[at].as_ref();
                if asked[at] == name {
                    continue;
                }
                name.clone_into(&mut asked[at]);
                if name == path {
                    // Git can have both. Its own name stands for itself then.
                    found[at] = Some(name.to_owned());
                    exact += 1;
                } else if found[at].is_none() && same(name, path) {
                    found[at] = Some(name.to_owned());
                }
            }
        }
        if exact == paths.len() {
            break;
        }
    }
    if exact == paths.len() {
        let _ = child.kill();
        child.wait()?;
    } else if !child.wait()?.success() {
        return Err(io::Error::other("Could not read the names in Git's index."));
    }
    Ok(found)
}

/// The names under which Git can have `paths`, for a command that reads or resets by name and is
/// told [`AS_NAMED`]. After each path comes the name that the index has for it if that is another,
/// or for a file that is not in there its name as Git composes it. The path itself stays: a
/// commit can have it where the index has the other, as after a rename in letter case.
pub(crate) fn names(worktree: &Path, paths: &[impl AsRef<Path>]) -> io::Result<Vec<PathBuf>> {
    let mut names = Vec::new();
    for (path, found) in paths.iter().zip(in_index(worktree, paths)?) {
        let path = path.as_ref();
        names.push(path.to_owned());
        let other =
            found.or_else(|| in_parts(path).then(|| composed(&path.to_string_lossy()).into()));
        names.extend(other.filter(|other| other != path));
    }
    Ok(names)
}

/// The untracked files among `names`, as Git lists them, that are none: on macOS it has the file
/// under a name in parts, or in another letter case, and lists it a second time as a new one.
pub fn doubles<'a>(
    worktree: &Path,
    names: impl Iterator<Item = &'a str>,
) -> io::Result<HashSet<&'a str>> {
    // Git itself takes care of the letter case of plain names, if it is set to.
    let folds = LazyCell::new(|| is_set(worktree, "core.ignorecase"));
    let names = names.filter(|name| cfg!(target_os = "macos") && !(name.is_ascii() && *folds));
    let names: Vec<_> = names.collect();
    let found = in_index(worktree, &names)?;
    let doubles = names.into_iter().zip(found);
    let other = |(name, found): &(&str, Option<PathBuf>)| {
        found.as_deref().is_some_and(|f| f != Path::new(name))
    };
    Ok(doubles.filter(other).map(|(name, _)| name).collect())
}

#[cfg(test)]
mod tests;
