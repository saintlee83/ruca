//! Name-only directory browsing before the destination has registered a project.
use super::{create, dir_id, git_admin, private_stage};
use crate::shares::{DENIED, Fault, INVALID};
use cap_fs_ext::DirExt;
use cap_std::fs::Dir;
use same_file::Handle;
use serde::Serialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const LIMIT: usize = 4096;

pub(crate) struct Grant {
    path: PathBuf,
    root: Handle,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    name: String,
    is_directory: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    is_symlink: Option<bool>,
}

fn public_name(name: &str) -> bool {
    if name.is_empty()
        || matches!(name, "." | "..")
        || ruca_workspace::spelling::is_git(name.as_ref())
        || name
            .get(..create::STAGE_PREFIX.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(create::STAGE_PREFIX))
    {
        return false;
    }
    #[cfg(windows)]
    return super::valid_edit_name(name);
    // HFS can ignore these characters when looking up a protected name.
    #[cfg(target_os = "macos")]
    return !name.chars().any(|c| matches!(c, '\u{200c}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{206a}'..='\u{206f}' | '\u{feff}'));
    #[cfg(not(any(windows, target_os = "macos")))]
    true
}

fn public_directory(dir: &Dir) -> Result<(), Fault> {
    #[cfg(windows)]
    create::reject_reparse(dir)?;
    if private_stage(dir)? || git_admin(dir)? {
        return Err(DENIED);
    }
    Ok(())
}

fn descend(parent: &Dir, name: &str) -> Result<Dir, Fault> {
    if !public_name(name) {
        return Err(DENIED);
    }
    let child = parent.open_dir_nofollow(name).map_err(|_| DENIED)?;
    public_directory(&child)?;
    Ok(child)
}

fn walk(mut dir: Dir, relative: &Path) -> Result<Dir, Fault> {
    for part in relative {
        dir = descend(&dir, part.to_str().ok_or(DENIED)?)?;
    }
    Ok(dir)
}

// Reopen each component from the filesystem root without following links, including
// the owner's grant itself. A moved pin must never authorize a replacement directory.
fn open_root(path: &Path) -> Result<Dir, Fault> {
    let volume = path
        .ancestors()
        .last()
        .filter(|p| p.has_root())
        .ok_or(DENIED)?;
    let dir = Dir::open_ambient_dir(volume, cap_std::ambient_authority()).map_err(|_| DENIED)?;
    public_directory(&dir)?;
    walk(dir, path.strip_prefix(volume).map_err(|_| DENIED)?)
}

impl Grant {
    pub(crate) fn open(path: &Path) -> anyhow::Result<Self> {
        anyhow::ensure!(
            !path
                .components()
                .any(|c| c == std::path::Component::ParentDir),
            "Choose a browse directory without parent traversal"
        );
        let abs = std::path::absolute(path)?;
        let denied = |_| {
            anyhow::anyhow!(
                "Choose an accessible directory without links or private administration data"
            )
        };
        let root = super::pin_directory(&open_root(&abs).map_err(denied)?).map_err(denied)?;
        let path = ruca_workspace::canonical_path(&abs)?;
        anyhow::ensure!(
            path.to_str().is_some_and(|s| s.len() <= LIMIT)
                && dir_id(&open_root(&path).map_err(denied)?).map_err(denied)? == root,
            "Invalid or changed browse root"
        );
        Ok(Self { path, root })
    }

    pub(crate) fn checked_root(&self) -> Result<Dir, Fault> {
        crate::shares::guard_wsl(&self.path)?;
        self.directory(Path::new(""))
    }

    fn directory(&self, relative: &Path) -> Result<Dir, Fault> {
        let root = open_root(&self.path)?;
        if dir_id(&root)? != self.root {
            return Err(DENIED);
        }
        walk(root, relative)
    }

    pub(crate) fn read(&self, params: &Value) -> Result<Value, Fault> {
        let raw = params["dirPath"].as_str().ok_or(INVALID)?;
        if params.as_object().is_none_or(|p| p.len() != 1)
            || raw.is_empty()
            || raw.len() > LIMIT
            || raw.contains('\0')
            || raw
                .split(std::path::is_separator)
                .any(|p| matches!(p, "." | ".."))
        {
            return Err(INVALID);
        }
        let relative = if raw == "~" {
            Path::new("")
        } else if let Some(path) = raw
            .strip_prefix('~')
            .and_then(|suffix| suffix.strip_prefix(std::path::is_separator))
        {
            let path = Path::new(path);
            if path
                .components()
                .any(|c| !matches!(c, std::path::Component::Normal(_)))
            {
                return Err(INVALID);
            }
            path
        } else {
            let path = Path::new(raw);
            if !path.is_absolute() {
                return Err(INVALID);
            }
            path.strip_prefix(&self.path).map_err(|_| DENIED)?
        };
        self.list(relative, false)
    }

    pub(crate) fn read_server(&self, params: &Value) -> Result<Value, Fault> {
        use std::path::Component;
        let fields = params.as_object().ok_or(INVALID)?;
        let raw = fields
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if raw.len() > LIMIT || raw.contains('\0') {
            return Err(INVALID);
        }
        let path = Path::new(raw);
        let relative = if path.is_absolute() {
            path.strip_prefix(&self.path).map_err(|_| DENIED)?
        } else if raw == "~" {
            Path::new("")
        } else {
            Path::new(
                raw.strip_prefix("~/")
                    .or_else(|| raw.strip_prefix("~\\"))
                    .unwrap_or(raw),
            )
        };
        let mut clean = PathBuf::new();
        for part in relative.components() {
            match part {
                Component::CurDir => (),
                Component::Normal(name) => clean.push(name),
                Component::ParentDir if clean.pop() => (),
                _ => return Err(DENIED),
            }
        }
        self.list(&clean, true)
    }

    fn list(&self, relative: &Path, server: bool) -> Result<Value, Fault> {
        crate::shares::guard_wsl(&self.path)?;
        let mut resolved = self.path.clone();
        resolved.extend(relative.iter());
        if resolved.to_str().is_none_or(|s| s.len() > LIMIT) {
            return Err(INVALID);
        }
        let dir = self.directory(relative)?;
        let mut entries = Vec::new();
        for (index, item) in dir.entries().map_err(|_| DENIED)?.enumerate() {
            if index == LIMIT {
                return Err((
                    "directory_too_large",
                    "Directory exceeds the shared browsing limit",
                ));
            }
            let item = item.map_err(|_| DENIED)?;
            let Ok(name) = item.file_name().into_string() else {
                continue;
            };
            if !public_name(&name) {
                continue;
            }
            let meta = match dir.symlink_metadata(&name) {
                Ok(meta) => meta,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => return Err(DENIED),
            };
            #[cfg(windows)]
            if cap_std::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0 {
                continue;
            }
            if !(meta.is_file() || meta.is_dir() && descend(&dir, &name).is_ok()) {
                continue;
            }
            entries.push(Entry {
                name,
                is_directory: meta.is_dir(),
                is_symlink: server.then_some(false),
            });
        }
        if dir_id(&self.directory(relative)?)? != dir_id(&dir)? {
            return Err(DENIED);
        }
        if server {
            let by_name = super::pages::name_order()?;
            entries.sort_unstable_by(|a, b| {
                b.is_directory
                    .cmp(&a.is_directory)
                    .then_with(|| by_name(&a.name, &b.name))
            });
        } else {
            entries
                .sort_by_cached_key(|e| (!e.is_directory, e.name.to_lowercase(), e.name.clone()));
        }
        Ok(json!({
            "entries": entries,
            "resolvedPath": resolved,
            "pathFlavor": if cfg!(windows) { "win32" } else { "posix" },
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture() -> anyhow::Result<(tempfile::TempDir, PathBuf)> {
        let temp = tempfile::tempdir()?;
        let root = ruca_workspace::canonical_path(temp.path())?.join("browse");
        fs::create_dir(&root)?;
        Ok((temp, root))
    }

    #[test]
    fn unregistered_directories_return_only_names_types_and_resolved_paths() -> anyhow::Result<()> {
        let (_temp, root) = fixture()?;
        let project = root.join("project");
        fs::create_dir_all(project.join(".git"))?;
        fs::create_dir(project.join("자료"))?;
        fs::write(project.join("README"), "FILE CONTENT MUST NOT BE RETURNED")?;
        fs::write(project.join(".settings"), "private content")?;
        let grant = Grant::open(&root)?;
        let flavor = if cfg!(windows) { "win32" } else { "posix" };
        assert_eq!(
            grant.read(&json!({"dirPath":"~"})).unwrap(),
            json!({
                "entries":[{"name":"project","isDirectory":true}], "resolvedPath":root,"pathFlavor":flavor
            })
        );
        let expected = json!({"entries":[
            {"name":"자료","isDirectory":true},
            {"name":".settings","isDirectory":false},
            {"name":"README","isDirectory":false}
        ],"resolvedPath":project,"pathFlavor":flavor});
        #[cfg(windows)]
        {
            assert_eq!(
                grant.read(&json!({"dirPath":r"~\project"})).unwrap(),
                expected
            );
            assert_eq!(
                grant.read(&json!({"dirPath":r"~\project\자료"})).unwrap()["entries"],
                json!([])
            );
            for escaped in [r"~\Z:\other", r"~\\\server\share"] {
                assert_eq!(grant.read(&json!({"dirPath":escaped})), Err(INVALID));
            }
            for foreign in [r"Y:\foreign", r"\\unselected\share"] {
                assert_eq!(grant.read(&json!({"dirPath":foreign})), Err(DENIED));
            }
        }
        #[cfg(not(windows))]
        assert_eq!(grant.read(&json!({"dirPath":r"~\project"})), Err(INVALID));
        for path in [json!("~/project"), json!(project)] {
            assert_eq!(grant.read(&json!({"dirPath":path})).unwrap(), expected);
        }
        assert_eq!(
            grant.read(&json!({"dirPath":"~/project/자료"})).unwrap()["entries"],
            json!([])
        );
        Ok(())
    }

    #[test]
    fn rejects_traversal_foreign_roots_malformed_parameters_and_private_directories()
    -> anyhow::Result<()> {
        let (temp, root) = fixture()?;
        for dir in [".git", "bare", "renamed-stage"] {
            fs::create_dir(root.join(dir))?;
        }
        fs::create_dir(root.join("bare/objects"))?;
        fs::write(root.join("bare/HEAD"), "ref: refs/heads/main")?;
        fs::write(root.join("renamed-stage").join(create::STAGE_PAYLOAD), "")?;
        fs::write(root.join(format!("{}temporary", create::STAGE_PREFIX)), "")?;
        let grant = Grant::open(&root)?;
        assert_eq!(
            grant.read(&json!({"dirPath":"~"})).unwrap()["entries"],
            json!([])
        );
        for name in [".git", ".Git", "bare", "renamed-stage"] {
            assert_eq!(
                grant.read(&json!({"dirPath":format!("~/{name}")})),
                Err(DENIED)
            );
        }
        assert!(Grant::open(&root.join(".git")).is_err());
        assert!(Grant::open(&root.join("bare/objects")).is_err());
        assert!(Grant::open(&root.join("renamed-stage")).is_err());
        let foreign = ruca_workspace::canonical_path(temp.path())?.join("browse-more");
        fs::create_dir(&foreign)?;
        assert_eq!(grant.read(&json!({"dirPath":foreign})), Err(DENIED));
        for bad in [
            json!({}),
            json!(null),
            json!({"dirPath":null}),
            json!({"dirPath":"","other":true}),
            json!({"dirPath":"~","extra":0}),
            json!({"dirPath":"."}),
            json!({"dirPath":"child"}),
            json!({"dirPath":"~/missing/../"}),
            json!({"dirPath":"~//escape"}),
            json!({"dirPath":format!("{}/../browse",root.display())}),
            json!({"dirPath":"~/a\0b"}),
            json!({"dirPath":"x".repeat(4097)}),
        ] {
            assert_eq!(grant.read(&bad), Err(INVALID), "{bad}");
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinks_and_replaced_roots_even_when_the_link_points_at_the_original()
    -> anyhow::Result<()> {
        use std::os::unix::fs::symlink;
        let (temp, root) = fixture()?;
        let parent = ruca_workspace::canonical_path(temp.path())?;
        let outside = parent.join("sibling");
        fs::create_dir(&outside)?;
        fs::write(outside.join("hidden"), "")?;
        symlink(&outside, root.join("linked"))?;
        symlink(outside.join("hidden"), root.join("linked-file"))?;
        let grant = Grant::open(&root)?;
        assert!(Grant::open(&root.join("linked")).is_err());
        assert_eq!(
            grant.read(&json!({"dirPath":"~"})).unwrap()["entries"],
            json!([])
        );
        assert_eq!(grant.read(&json!({"dirPath":"~/linked"})), Err(DENIED));
        assert_eq!(grant.read(&json!({"dirPath":"~/linked-file"})), Err(DENIED));
        let original = parent.join("moved");
        fs::rename(&root, &original)?;
        fs::create_dir(&root)?;
        assert_eq!(grant.read(&json!({"dirPath":"~"})), Err(DENIED));
        fs::remove_dir(&root)?;
        symlink(&original, &root)?;
        assert_eq!(grant.read(&json!({"dirPath":"~"})), Err(DENIED));
        Ok(())
    }

    #[test]
    fn limits_scanned_entries_including_hidden_stages() -> anyhow::Result<()> {
        let (_temp, root) = fixture()?;
        let grant = Grant::open(&root)?;
        for n in 0..LIMIT {
            fs::write(root.join(format!("{}{n}", create::STAGE_PREFIX)), [])?;
        }
        assert_eq!(
            grant.read(&json!({"dirPath":"~"})).unwrap()["entries"],
            json!([])
        );
        fs::write(root.join("last"), [])?;
        assert_eq!(
            grant.read(&json!({"dirPath":"~"})).unwrap_err().0,
            "directory_too_large"
        );
        Ok(())
    }
}
