//! Copies of a skill folder in the folders agents read skills from. A copy never replaces what
//! is there, and appears under its name only once it is complete.
mod version;
use crate::{canonical_path, invalid};
use cap_std::{ambient_authority, fs::Dir};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};
pub use version::{FolderVersion, folder_version};

const MAX_ENTRIES: usize = 1000;
const MAX_DEPTH: usize = 12;
const MAX_BYTES: u64 = 32 * 1024 * 1024;

/// What is not part of a skill: Finder's view settings, a checkout's history, and the mark
/// Ruca leaves in the copies its command line manages.
const LEFT_OUT: [&str; 2] = [".DS_Store", ".ruca-managed-skill-v1"];

/// A skill folder as read: its files' bytes, its folders (`None`), and which files run.
#[derive(PartialEq)]
pub struct Contents {
    entries: BTreeMap<PathBuf, Option<Vec<u8>>>,
    executable: BTreeSet<PathBuf>,
}

impl Contents {
    /// A skill that is only a SKILL.md.
    pub fn of_doc(doc: Vec<u8>) -> Self {
        Self {
            entries: BTreeMap::from([("SKILL.md".into(), Some(doc))]),
            executable: BTreeSet::new(),
        }
    }

    pub fn files(&self) -> usize {
        self.entries.values().flatten().count()
    }

    /// The total for a group of skills can be bounded separately from each folder.
    pub fn bytes(&self) -> usize {
        self.entries.values().flatten().map(Vec::len).sum()
    }

    /// The bytes of its SKILL.md, which `read` makes sure of.
    pub fn doc(&self) -> &[u8] {
        let doc = self.entries.get(Path::new("SKILL.md"));
        doc.and_then(Option::as_deref).unwrap_or_default()
    }
}

/// A folder agents read skills from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// The home folder or a workspace.
    pub base: PathBuf,
    /// The skills folder under it, such as `.claude/skills`.
    pub folder: &'static str,
    /// Whether the skills folder must really be inside `base`: a repository's links must not
    /// lead a copy out of it, while a home folder's are its owner's.
    pub confined: bool,
}

/// What a place has under a skill's name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Held {
    Missing,
    Same,
    Other,
}

impl Place {
    pub fn path(&self) -> PathBuf {
        self.base.join(self.folder)
    }

    /// Where the skill folder `name` belongs, with links in the way resolved.
    pub fn destination(&self, name: &OsStr) -> io::Result<PathBuf> {
        let root = resolved(&self.path())?;
        if self.confined && !root.starts_with(canonical_path(&self.base)?) {
            return Err(invalid(format!(
                "{} leads out of the workspace, to {}. Nothing is copied there.",
                self.folder,
                root.display()
            )));
        }
        Ok(root.join(name))
    }
}

/// The real path of the part that exists, with the rest after it.
fn resolved(path: &Path) -> io::Result<PathBuf> {
    match path.symlink_metadata() {
        Ok(_) => canonical_path(path),
        Err(e) if e.kind() == io::ErrorKind::NotFound => match (path.parent(), path.file_name()) {
            (Some(parent), Some(name)) => Ok(resolved(parent)?.join(name)),
            _ => Err(e),
        },
        Err(e) => Err(e),
    }
}

/// Reads the skill folder at `source`, which may itself be a link. A link inside it is read as
/// what it leads to, unless that is outside the folder.
pub fn read(source: &Path) -> io::Result<Contents> {
    read_dir(Dir::open_ambient_dir(source, ambient_authority())?)
}

/// Open a project skill relative to its selected root. A link swapped in
/// between discovering the skill and reading its files cannot leave the root.
pub fn read_below(root: &Path, relative: &Path) -> io::Result<Contents> {
    let base = Dir::open_ambient_dir(root, ambient_authority())?;
    let dir = base.open_dir(relative)?;
    if !dir.symlink_metadata("SKILL.md")?.is_file() {
        return Err(invalid("A project skill needs a regular SKILL.md."));
    }
    read_dir(dir)
}

fn read_dir(dir: Dir) -> io::Result<Contents> {
    let mut found = Contents {
        entries: BTreeMap::new(),
        executable: BTreeSet::new(),
    };
    walk(&dir, Path::new(""), &mut 0, &mut found)?;
    if !matches!(found.entries.get(Path::new("SKILL.md")), Some(Some(_))) {
        return Err(invalid("The folder has no SKILL.md."));
    }
    Ok(found)
}

fn walk(dir: &Dir, under: &Path, bytes: &mut u64, found: &mut Contents) -> io::Result<()> {
    let listed = if under.as_os_str().is_empty() {
        dir.entries()?
    } else {
        dir.read_dir(under)?
    };
    for entry in listed {
        let entry = entry?;
        let name = entry.file_name();
        if crate::spelling::is_git(&name) || LEFT_OUT.iter().any(|left| name == *left) {
            continue;
        }
        let path = under.join(&name);
        let shown = path.display();
        if found.entries.len() >= MAX_ENTRIES || path.components().count() > MAX_DEPTH {
            return Err(invalid(format!(
                "The folder has more than {MAX_ENTRIES} entries or {MAX_DEPTH} levels, too many for a skill."
            )));
        }
        // The directory handle refuses to follow a link out of the skill folder.
        let meta = match dir.metadata(&path) {
            Err(_) if entry.file_type()?.is_symlink() => {
                return Err(invalid(format!(
                    "{shown} is a link that is broken or leads out of the skill folder."
                )));
            }
            other => other?,
        };
        if meta.is_dir() {
            found.entries.insert(path.clone(), None);
            walk(dir, &path, bytes, found)?;
        } else if meta.is_file() {
            let room = MAX_BYTES - *bytes;
            let mut data = vec![];
            dir.open(&path)?.take(room + 1).read_to_end(&mut data)?;
            if data.len() as u64 > room {
                return Err(invalid(format!(
                    "The folder is over {} MB, too large for a skill.",
                    MAX_BYTES >> 20
                )));
            }
            *bytes += data.len() as u64;
            if executable(&meta) {
                found.executable.insert(path.clone());
            }
            found.entries.insert(path, Some(data));
        } else {
            return Err(invalid(format!(
                "{shown} is neither a file nor a folder, so it can't be copied."
            )));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn executable(meta: &cap_std::fs::Metadata) -> bool {
    use cap_std::fs::PermissionsExt;
    meta.permissions().mode() & 0o100 != 0
}
#[cfg(not(unix))]
fn executable(_: &cap_std::fs::Metadata) -> bool {
    false
}

/// What is at `dest` next to the skill at `source`, whose contents are `None` when unreadable.
pub fn held(source: &Path, contents: Option<&Contents>, dest: &Path) -> io::Result<Held> {
    match dest.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Held::Missing),
        other => other?,
    };
    // A link to the skill, or the skill itself.
    if canonical_path(dest).ok() == Some(canonical_path(source)?) {
        return Ok(Held::Same);
    }
    let same = contents.is_some_and(|c| read(dest).is_ok_and(|there| there == *c));
    Ok(if same { Held::Same } else { Held::Other })
}

/// Copies the skill at `source`, read again now, to `shown`, the destination the user saw.
/// Returns false when the same skill is there already.
pub fn copy(source: &Path, place: &Place, shown: &Path) -> io::Result<bool> {
    let contents = read(source)?;
    let name = shown
        .file_name()
        .ok_or_else(|| invalid("The destination has no name."))?;
    if place.destination(name)? != shown {
        return Err(invalid(format!(
            "{} no longer leads where it did. Open Manage installs again.",
            place.folder
        )));
    }
    if shown.starts_with(canonical_path(source)?) && held(source, None, shown)? != Held::Same {
        return Err(invalid("The destination is inside the skill folder."));
    }
    let taken = || {
        invalid(format!(
            "{} already exists with other content. It was left as it is: move or rename it yourself, then add the skill again.",
            shown.display()
        ))
    };
    match held(source, Some(&contents), shown)? {
        Held::Same => return Ok(false),
        Held::Other => return Err(taken()),
        Held::Missing => {}
    }
    match save(&contents, shown) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(taken()),
        other => other.map(|()| true),
    }
}

/// Writes `contents` to `dest`, complete or not at all. Something that is there already stays, and
/// the error is `AlreadyExists`.
pub fn save(contents: &Contents, dest: &Path) -> io::Result<()> {
    let name = dest
        .file_name()
        .ok_or_else(|| invalid("The destination has no name."))?;
    let root = dest
        .parent()
        .ok_or_else(|| invalid("The destination has no parent folder."))?;
    let created: Vec<&Path> = root.ancestors().take_while(|p| !p.exists()).collect();
    let written = fs::create_dir_all(root).and_then(|()| write(contents, root, name));
    if written.is_err() {
        // Only folders made just now, and only while empty.
        for folder in created {
            let _ = fs::remove_dir(folder);
        }
    }
    written
}

/// Writes a temporary sibling, then renames it to `name` unless something is there by now.
fn write(contents: &Contents, root: &Path, name: &OsStr) -> io::Result<()> {
    let name = name
        .to_str()
        .ok_or_else(|| invalid("The skill folder's name is not valid UTF-8."))?;
    let scratch = tempfile::Builder::new()
        .prefix(".ruca-skill-")
        .tempdir_in(root)?;
    let staged = scratch.path().join("skill");
    fs::create_dir(&staged)?;
    for (path, data) in &contents.entries {
        let path = staged.join(path);
        match data {
            Some(data) => fs::write(path, data)?,
            None => fs::create_dir(path)?,
        }
    }
    #[cfg(unix)]
    for path in &contents.executable {
        use std::os::unix::fs::PermissionsExt;
        let path = staged.join(path);
        // Whoever may read it, by the user's umask, may run it.
        let mode = fs::metadata(&path)?.permissions().mode();
        fs::set_permissions(
            &path,
            fs::Permissions::from_mode(mode | (mode & 0o444) >> 2),
        )?;
    }
    let from = Dir::open_ambient_dir(scratch.path(), ambient_authority())?;
    let to = Dir::open_ambient_dir(root, ambient_authority())?;
    crate::file_import::publish_prepared_directory(&from, "skill", &to, name)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = "---\nname: pdf\n---\n# PDF\n";

    fn skill(dir: &Path) -> io::Result<()> {
        fs::create_dir_all(dir.join("scripts"))?;
        fs::write(dir.join("SKILL.md"), DOC)?;
        fs::write(dir.join("scripts/run.sh"), "#!/bin/sh\n")
    }

    /// A skill `pdf` for Claude under a home folder, and that home's folder for Codex.
    fn fixture() -> io::Result<(tempfile::TempDir, PathBuf, Place, PathBuf)> {
        let home = tempfile::tempdir()?;
        let source = home.path().join(".claude/skills/pdf");
        skill(&source)?;
        let place = Place {
            base: home.path().to_owned(),
            folder: ".codex/skills",
            confined: false,
        };
        let dest = place.destination("pdf".as_ref())?;
        Ok((home, source, place, dest))
    }

    #[test]
    fn the_whole_folder_is_copied_once_and_leaves_no_staging() -> io::Result<()> {
        let (home, source, place, dest) = fixture()?;
        fs::create_dir(source.join(".Git"))?;
        fs::write(source.join(".DS_Store"), "x")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(
                source.join("scripts/run.sh"),
                fs::Permissions::from_mode(0o755),
            )?;
        }
        assert_eq!(held(&source, Some(&read(&source)?), &dest)?, Held::Missing);
        // Changed after it was looked at: the copy is of what is there now.
        fs::write(source.join("extra.txt"), "new")?;
        assert!(copy(&source, &place, &dest)?);
        assert_eq!(fs::read_to_string(dest.join("SKILL.md"))?, DOC);
        assert_eq!(fs::read_to_string(dest.join("extra.txt"))?, "new");
        assert!(!dest.join(".Git").exists() && !dest.join(".DS_Store").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |file: &str| -> io::Result<u32> {
                Ok(fs::metadata(dest.join(file))?.permissions().mode() & 0o100)
            };
            assert_eq!((mode("scripts/run.sh")?, mode("SKILL.md")?), (0o100, 0));
        }
        assert_eq!(held(&source, Some(&read(&source)?), &dest)?, Held::Same);
        assert!(!copy(&source, &place, &dest)?);
        assert_eq!(fs::read_dir(home.path().join(".codex/skills"))?.count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // The same bytes, but its script no longer runs.
            let script = dest.join("scripts/run.sh");
            fs::set_permissions(script, fs::Permissions::from_mode(0o644))?;
            assert_eq!(held(&source, Some(&read(&source)?), &dest)?, Held::Other);
        }
        Ok(())
    }

    #[test]
    fn other_content_under_the_name_is_never_replaced() -> io::Result<()> {
        let (_home, source, place, dest) = fixture()?;
        fs::create_dir_all(&dest)?;
        fs::write(dest.join("SKILL.md"), "mine")?;
        assert_eq!(held(&source, Some(&read(&source)?), &dest)?, Held::Other);
        let error = copy(&source, &place, &dest).unwrap_err().to_string();
        assert!(error.contains("other content"), "{error}");
        // The rename itself refuses too, even an empty folder that came up meanwhile.
        fs::remove_file(dest.join("SKILL.md"))?;
        assert!(write(&read(&source)?, dest.parent().unwrap(), "pdf".as_ref()).is_err());
        assert_eq!(fs::read_dir(&dest)?.count(), 0);
        assert_eq!(fs::read_dir(dest.parent().unwrap())?.count(), 1);
        Ok(())
    }

    #[test]
    fn an_oversized_or_incomplete_folder_is_refused_before_anything_is_made() -> io::Result<()> {
        let (home, source, place, dest) = fixture()?;
        let big = fs::File::create(source.join("big"))?;
        big.set_len(MAX_BYTES)?;
        let error = copy(&source, &place, &dest).unwrap_err().to_string();
        assert!(error.contains("too large"), "{error}");
        fs::remove_file(source.join("big"))?;
        for n in 0..MAX_ENTRIES {
            fs::write(source.join(format!("f{n}")), "")?;
        }
        let error = copy(&source, &place, &dest).unwrap_err().to_string();
        assert!(error.contains("too many"), "{error}");
        fs::remove_file(source.join("SKILL.md"))?;
        assert!(copy(&source, &place, &dest).is_err());
        assert!(!home.path().join(".codex").exists());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_write_leaves_nothing_behind() -> io::Result<()> {
        use std::os::unix::ffi::OsStrExt;
        let (home, source, _, _) = fixture()?;
        let place = Place {
            base: home.path().to_owned(),
            folder: ".codex/skills",
            confined: false,
        };
        // Refused only once the folders are made.
        let shown = place.destination(OsStr::from_bytes(b"pdf\xff"))?;
        assert!(copy(&source, &place, &shown).is_err());
        assert!(!home.path().join(".codex").exists());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn links_out_of_the_folder_and_special_files_are_refused() -> io::Result<()> {
        use std::os::unix::fs::symlink;
        let (home, source, place, dest) = fixture()?;
        fs::write(home.path().join("secret"), "s")?;
        symlink("scripts/run.sh", source.join("inside"))?;
        for target in ["../../../secret", "/etc/hosts", "gone"] {
            symlink(target, source.join("out"))?;
            let error = copy(&source, &place, &dest).unwrap_err().to_string();
            assert!(error.contains("out is a link"), "{target}: {error}");
            fs::remove_file(source.join("out"))?;
        }
        let socket = std::os::unix::net::UnixListener::bind(source.join("s"))?;
        let error = copy(&source, &place, &dest).unwrap_err().to_string();
        assert!(error.contains("neither a file nor a folder"), "{error}");
        drop(socket);
        fs::remove_file(source.join("s"))?;
        // A link that stays inside is copied as the file it leads to.
        assert!(copy(&source, &place, &dest)?);
        assert!(dest.join("inside").symlink_metadata()?.is_file());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_workspace_s_link_cannot_lead_the_copy_away() -> io::Result<()> {
        use std::os::unix::fs::symlink;
        let (home, source, mut place, _) = fixture()?;
        let workspace = home.path().join("workspace");
        fs::create_dir_all(workspace.join(".codex"))?;
        place.base = workspace.clone();
        place.confined = true;
        let shown = place.destination("pdf".as_ref())?;
        // The folder became a link after the destination was shown.
        fs::create_dir(home.path().join("elsewhere"))?;
        symlink(
            home.path().join("elsewhere"),
            workspace.join(".codex/skills"),
        )?;
        let error = copy(&source, &place, &shown).unwrap_err().to_string();
        assert!(error.contains("out of the workspace"), "{error}");
        place.confined = false;
        assert!(copy(&source, &place, &shown).is_err());
        assert_eq!(fs::read_dir(home.path().join("elsewhere"))?.count(), 0);
        // A link to the skill itself counts as installed.
        let linked = home.path().join("elsewhere/pdf");
        symlink(&source, &linked)?;
        assert_eq!(held(&source, None, &linked)?, Held::Same);
        Ok(())
    }
}
