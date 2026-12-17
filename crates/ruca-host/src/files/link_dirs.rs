//! Resolve link text component by component from granted directory handles.
use super::{
    Dir, Fault, File, Handle, UNREADABLE, check_child, dir_id, single_regular, valid_edit_name,
};
use crate::shares::{DENIED, Share};
use cap_fs_ext::DirExt;
use std::{collections::VecDeque, path::Component};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::target;
#[cfg(not(windows))]
fn target(dir: &Dir, name: &str) -> Option<std::path::PathBuf> {
    dir.read_link_contents(name).ok()
}

pub(super) fn is_link(meta: &cap_std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use cap_std::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

const MAX_LINKS: usize = 16;
const DEPTH: usize = 64;
const WORK: usize = 16_384;
const LIMIT: Fault = (
    "directory_link_limit",
    "Too many link components to classify in this directory",
);

pub(super) struct Links<'a> {
    share: &'a Share,
    base: Vec<Dir>,
    path: Vec<String>,
    nested: &'a [Handle],
    protected: &'a [Handle],
    steps: usize,
}

fn subdir(dir: &Dir, name: &str, nested: &[Handle], protected: &[Handle]) -> Option<Dir> {
    let child = dir.open_dir_nofollow(name).ok()?;
    #[cfg(windows)]
    super::create::reject_reparse(&child).ok()?;
    check_child(&child, nested, protected).ok()?;
    Some(child)
}

impl<'a> Links<'a> {
    pub fn new(
        share: &'a Share,
        path: &[&str],
        directory: &Dir,
        nested: &'a [Handle],
        protected: &'a [Handle],
    ) -> Result<Self, Fault> {
        if path.len() > DEPTH {
            return Err(LIMIT);
        }
        let mut base = vec![share.root.try_clone().map_err(|_| UNREADABLE)?];
        for name in path {
            let child = subdir(base.last().unwrap(), name, nested, protected).ok_or(DENIED)?;
            base.push(child);
        }
        if dir_id(base.last().unwrap())? != dir_id(directory)? {
            return Err(DENIED);
        }
        Ok(Self {
            share,
            base,
            path: path.iter().map(|name| (*name).to_owned()).collect(),
            nested,
            protected,
            steps: 0,
        })
    }
    pub fn directory(&mut self, name: &str) -> Result<bool, Fault> {
        let probe = |this: &mut Self| match this.walk(&[name], true)? {
            Resolved::Directory(dir, _) => dir_id(&dir).ok(),
            Resolved::File(..) => None,
        };
        let result = probe(self).is_some_and(|first| probe(self).as_ref() == Some(&first));
        if self.steps > WORK {
            return Err(LIMIT);
        }
        Ok(result)
    }

    pub(super) fn resolve(&mut self, path: &[&str]) -> Result<Resolved, Fault> {
        self.walk(path, false).ok_or(DENIED)
    }

    fn walk(&mut self, path: &[&str], classify: bool) -> Option<Resolved> {
        if path.len() > DEPTH || path.iter().any(|name| !valid_edit_name(name)) {
            return None;
        }
        let mut base_depth = self.base.len();
        let mut stack: Vec<(String, Dir)> = Vec::new();
        let mut pending: VecDeque<_> = path.iter().map(|name| (*name).to_owned()).collect();
        let mut links = 0;
        while let Some(part) = pending.pop_front() {
            self.steps += 1;
            if self.steps > WORK || base_depth + stack.len() > DEPTH + 1 {
                return None;
            }
            if part == "." {
                continue;
            }
            if part == ".." {
                if stack.pop().is_none() {
                    if base_depth == 1 {
                        return None;
                    }
                    base_depth -= 1;
                }
                continue;
            }
            let parent = stack
                .last()
                .map_or(&self.base[base_depth - 1], |(_, dir)| dir);
            let meta = parent.symlink_metadata(&part).ok()?;
            if !is_link(&meta) {
                if classify && links == 0 {
                    return None;
                }
                if meta.is_file() && !classify && pending.is_empty() {
                    let file = single_regular(parent, &part, false).ok()?;
                    return Some(Resolved::File(file, part));
                }
                if !meta.is_dir() || base_depth + stack.len() > DEPTH {
                    return None;
                }
                let child = subdir(parent, &part, self.nested, self.protected)?;
                stack.push((part, child));
                continue;
            }
            links += 1;
            if links > MAX_LINKS {
                return None;
            }
            // Read the link itself. Never stat or canonicalize the supplied target path.
            let target = target(parent, &part)?;
            if target.as_os_str().is_empty() || target.as_os_str().len() > 4096 {
                return None;
            }
            // A trailing separator or "/." requires a directory even for a final link.
            let text = target.to_str()?;
            if text.ends_with('/')
                || text.ends_with("/.")
                || cfg!(windows) && (text.ends_with('\\') || text.ends_with("\\."))
            {
                pending.push_front(".".into());
            }
            let relative = if target.is_absolute() {
                let inside = target
                    .strip_prefix(&self.share.path)
                    .or_else(|_| target.strip_prefix(&self.share.supplied_path))
                    .ok()?;
                base_depth = 1;
                stack.clear();
                inside
            } else {
                target.as_path()
            };
            for component in relative.components().rev() {
                match component {
                    Component::CurDir => (),
                    Component::ParentDir => pending.push_front("..".into()),
                    Component::Normal(s) => {
                        let s = s.to_str()?;
                        if !valid_edit_name(s) {
                            return None;
                        }
                        pending.push_front(s.into());
                    }
                    _ => return None,
                }
                if pending.len() > DEPTH {
                    return None;
                }
            }
        }
        let names = if classify {
            Vec::new()
        } else {
            self.path[..base_depth - 1]
                .iter()
                .cloned()
                .chain(stack.iter().map(|(name, _)| name.clone()))
                .collect()
        };
        let dir = match stack.pop() {
            Some((_, dir)) => dir,
            None => self.base[base_depth - 1].try_clone().ok()?,
        };
        Some(Resolved::Directory(dir, names))
    }
}

pub(super) enum Resolved {
    Directory(Dir, Vec<String>),
    File(File, String),
}
impl Resolved {
    pub(super) fn identity(&self) -> Result<Handle, Fault> {
        match self {
            Self::Directory(dir, _) => dir_id(dir),
            Self::File(file, _) => {
                Handle::from_file(file.try_clone().map_err(|_| UNREADABLE)?.into_std())
                    .map_err(|_| UNREADABLE)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shares::Shares;
    use ruca_workspace::{ProjectKind, Store};
    use std::fs;

    #[test]
    fn directory_links_bound_component_inspections() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("work");
        fs::create_dir(&root)?;
        let store = Store::new(tmp.path().join("profile"));
        let root = store.add_as(&root, ProjectKind::Folder)?.path;
        let shares = Shares::open(&store, &[root])?;
        let share = &shares.0[0];
        let mut links = Links::new(share, &[], &share.root, &[], &[]).unwrap();
        links.steps = WORK - 1;
        assert_eq!(links.directory("missing"), Ok(false));
        assert_eq!(links.directory("missing"), Err(LIMIT));
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn directory_links_junctions_and_cached_windows_directory_rename() -> anyhow::Result<()> {
        use crate::files::pages::Cache;
        use serde_json::json;
        let tmp = tempfile::tempdir()?;
        // mklink records the target spelling. Match the long path registered for
        // the grant even when Windows supplied TEMP through an 8.3 alias.
        let base = ruca_workspace::canonical_path(tmp.path())?;
        let root = base.join("work");
        let folder = root.join("folder");
        let dest = root.join("actual");
        let external = base.join("another");
        for d in [&folder, &dest, &external] {
            fs::create_dir_all(d)?;
        }
        let store = Store::new(base.join("profile"));
        let root = store.add_as(&root, ProjectKind::Folder)?.path;
        let shares = Shares::open(&store, std::slice::from_ref(&root))?;
        let share = &shares.0[0];
        for (name, to) in [("inside", &dest), ("outside", &external)] {
            let status = std::process::Command::new("cmd.exe")
                .args(["/d", "/c", "mklink", "/J"])
                .arg(folder.join(name))
                .arg(to)
                .status()?;
            anyhow::ensure!(status.success(), "mklink /J failed for {name}");
            let dir = share.root.open_dir_nofollow("folder")?;
            assert_eq!(target(&dir, name).as_deref(), Some(to.as_path()), "{name}");
        }
        let cache = Cache::new(false).connection();
        let page = |after: bool| {
            let dir = share.root.open_dir_nofollow("folder")?;
            let mut links = Links::new(share, &["folder"], &dir, &[], &[]).unwrap();
            let mut args = json!({"worktree":root,"relativePath":"folder","limit":1});
            if after {
                args["after"] = json!({"name":"inside","isDirectory":true});
            }
            Ok::<_, anyhow::Error>(
                cache
                    .read(&dir, &share.id, &args, "id", Some(&mut links))
                    .unwrap(),
            )
        };
        let first = page(false)?;
        assert_eq!(
            first["entries"][0],
            json!({"name":"inside","isDirectory":true,"isSymlink":true})
        );
        let next = page(true)?;
        assert_eq!(
            next["entries"][0],
            json!({"name":"outside","isDirectory":false,"isSymlink":true})
        );
        assert_eq!(page(false)?["hasMore"], true);
        fs::rename(&folder, root.join("saved"))?;
        fs::create_dir(&folder)?;
        fs::write(folder.join("replacement"), b"")?;
        assert_eq!(page(true)?["entries"][0]["name"], "replacement");
        Ok(())
    }
}
