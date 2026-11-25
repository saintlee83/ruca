//! Bounded local snapshots for a single operator-selected folder upload.
use super::{
    Bounds, Id, Problem, admin, child_dir, id, invalid, name_ok, redirected, root_dir, tree,
};
use cap_fs_ext::{FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Component, Path, PathBuf},
};

pub struct Entry {
    pub path: String,
    pub directory: bool,
    pub sha256: String,
    pub size: u64,
}
pub struct FolderSource {
    pub entries: Vec<Entry>,
    pub digest: String,
    path: PathBuf,
    parent: Dir,
    root: Dir,
    bounds: Bounds,
    tree: tree::Tree,
}
fn problem(p: Problem) -> io::Error {
    match p {
        Problem::Skip(s) => invalid(format!("Cannot upload folder containing {s} input")),
        Problem::Failed(e) => e,
    }
}
fn identity(dir: &Dir) -> io::Result<Id> {
    Ok(id(&dir.dir_metadata()?))
}
impl FolderSource {
    pub fn open(
        input: &Path,
        protected: &[&Path],
        credential: Option<&fs::File>,
    ) -> io::Result<Self> {
        Self::open_at(input, protected, credential, crate::default_profile_dir()?)
    }
    fn open_at(
        input: &Path,
        protected: &[&Path],
        credential: Option<&fs::File>,
        profile: PathBuf,
    ) -> io::Result<Self> {
        let path = std::path::absolute(input)?;
        let leaf = path
            .file_name()
            .filter(|n| name_ok(n))
            .ok_or_else(|| invalid("Choose a named local folder"))?;
        let parent_path = path
            .parent()
            .ok_or_else(|| invalid("Choose a folder under a local directory"))?;
        let parent = root_dir(parent_path)?;
        let root = child_dir(&parent, leaf)?;
        let canonical = crate::canonical_path(&path)?;
        let store = crate::Store::new(profile.clone());
        let mut paths = vec![profile.clone()];
        paths.extend(protected.iter().map(|p| p.to_path_buf()));
        if profile.exists() {
            paths.extend(
                store
                    .environments()?
                    .into_values()
                    .map(|env| env.pairing_file),
            );
            paths.extend(
                store
                    .list()?
                    .into_iter()
                    .map(|p| p.path)
                    .filter(|p| !canonical.starts_with(p)),
            );
        }
        let mut ids = BTreeSet::new();
        if let Some(f) = credential {
            let meta = cap_std::fs::Metadata::from_file(f)?;
            if meta.is_file() {
                ids.insert(id(&meta));
            }
        }
        for p in &paths {
            let absolute = std::path::absolute(p)?;
            if !super::local(&absolute) {
                continue;
            }
            if canonical.starts_with(&absolute) || absolute.starts_with(&canonical) {
                return Err(invalid("Selected source overlaps a protected path"));
            }
            let existing = match crate::canonical_path(p) {
                Ok(v) => v,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            if canonical.starts_with(&existing) || existing.starts_with(&canonical) {
                return Err(invalid("Selected source overlaps a protected path"));
            }
            if existing.is_dir() {
                ids.insert(identity(&root_dir(&existing)?)?);
            } else {
                let dir = root_dir(
                    existing
                        .parent()
                        .ok_or_else(|| invalid("Invalid protected file"))?,
                )?;
                let mut opt = OpenOptions::new();
                opt.read(true).follow(FollowSymlinks::No);
                #[cfg(unix)]
                {
                    use cap_fs_ext::OpenOptionsSyncExt;
                    opt.nonblock(true);
                }
                let file = dir.open_with(
                    existing
                        .file_name()
                        .ok_or_else(|| invalid("Invalid protected file"))?,
                    &opt,
                )?;
                ids.insert(id(&file.metadata()?));
            }
        }
        if path.components().any(|c|matches!(c,Component::Normal(n) if !name_ok(n) || n.to_str().is_some_and(|s|matches!(s.to_ascii_lowercase().as_str(),".ssh"|".aws"|".gnupg"|".kube")))) {
            return Err(invalid("Protected source ancestor"));
        }
        let bounds = Bounds {
            paths,
            ids,
            upload: true,
        };
        let checked = bounds.source_parent(
            parent_path,
            parent_path
                .ancestors()
                .last()
                .ok_or_else(|| invalid("Invalid volume"))?,
        )?;
        if identity(&checked)? != identity(&parent)? || admin(&root)? {
            return Err(invalid("Selected source changed or is protected"));
        }
        let tree = tree::scan(&parent, leaf, &bounds, None).map_err(problem)?;
        let root_id = identity(&root)?;
        if tree
            .get(Path::new(""))
            .is_none_or(|m| !m.directory || m.id != root_id)
        {
            return Err(invalid("Selected folder changed"));
        }
        let mut digest = Sha256::new();
        let mut entries = Vec::with_capacity(tree.len());
        for (p, m) in &tree {
            let relative = p
                .iter()
                .map(|n| n.to_str().expect("scanned UTF-8 components"))
                .collect::<Vec<_>>()
                .join("/");
            let hash = if m.directory {
                String::new()
            } else {
                m.bytes.iter().map(|n| format!("{n:02x}")).collect()
            };
            digest.update(serde_json::to_vec(&(
                &relative,
                m.id,
                m.modified,
                m.size,
                m.directory,
                &hash,
            ))?);
            entries.push(Entry {
                path: relative,
                directory: m.directory,
                sha256: hash,
                size: m.size,
            });
        }
        Ok(Self {
            entries,
            digest: format!("{:x}", digest.finalize()),
            path,
            parent,
            root,
            bounds,
            tree,
        })
    }
    fn current(&self) -> io::Result<()> {
        let parent = root_dir(self.path.parent().unwrap())?;
        let root = child_dir(&parent, self.path.file_name().unwrap())?;
        if identity(&parent)? != identity(&self.parent)?
            || identity(&root)? != identity(&self.root)?
        {
            return Err(invalid("Selected folder or parent was replaced"));
        }
        Ok(())
    }
    pub fn verify(&self) -> io::Result<()> {
        self.current()?;
        if tree::scan(
            &self.parent,
            self.path.file_name().unwrap(),
            &self.bounds,
            None,
        )
        .map_err(problem)?
            != self.tree
        {
            return Err(invalid("Selected folder contents changed"));
        }
        self.current()
    }
    pub fn open_file(&self, entry: &Entry) -> io::Result<fs::File> {
        self.current()?;
        let path = Path::new(&entry.path);
        let stamp = self
            .tree
            .get(path)
            .filter(|m| !m.directory)
            .ok_or_else(|| invalid("Unknown file in folder manifest"))?;
        let mut parent = self.root.try_clone()?;
        let mut sub = PathBuf::new();
        for part in path.parent().unwrap().iter() {
            parent = child_dir(&parent, part)?;
            sub.push(part);
            if self
                .tree
                .get(&sub)
                .is_none_or(|m| !m.directory || Some(m.id) != identity(&parent).ok())
            {
                return Err(invalid("Source directory changed"));
            }
        }
        let mut options = OpenOptions::new();
        options.read(true).follow(FollowSymlinks::No);
        #[cfg(unix)]
        {
            use cap_fs_ext::OpenOptionsSyncExt;
            options.nonblock(true);
        }
        let file = parent.open_with(path.file_name().unwrap(), &options)?;
        let m = file.metadata()?;
        if !m.is_file()
            || redirected(&m)
            || m.nlink() != 1
            || id(&m) != stamp.id
            || m.len() != stamp.size
            || m.modified()?.into_std() != stamp.modified
        {
            return Err(invalid("Source file changed"));
        }
        Ok(file.into_std())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn pinned_source_refuses_replacement_changed_bytes_and_credential_aliases() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let base = tmp.path().canonicalize()?;
        let profile = base.join("profile");
        let src = base.join("choose");
        fs::create_dir_all(src.join("안녕/empty"))?;
        let file = src.join("안녕/body");
        fs::write(&file, [0, 255])?;
        let open = || FolderSource::open_at(&src, &[], None, profile.clone());
        let snapshot = open()?;
        let entry = snapshot
            .entries
            .iter()
            .find(|e| e.path == "안녕/body")
            .unwrap();
        assert_eq!(snapshot.open_file(entry)?.metadata()?.len(), 2);
        let cred = fs::File::open(&file)?;
        assert!(FolderSource::open_at(&src, &[], Some(&cred), profile.clone()).is_err());
        fs::rename(src.join("안녕"), src.join("moved"))?;
        fs::create_dir(src.join("안녕"))?;
        fs::write(&file, [0, 255])?;
        assert!(snapshot.open_file(entry).is_err());
        assert!(snapshot.verify().is_err());
        assert_ne!(open()?.digest, snapshot.digest);
        let protected = base.join("key");
        fs::write(&protected, "credential")?;
        fs::hard_link(&protected, src.join("ordinary"))?;
        assert!(open().is_err());
        fs::remove_file(src.join("ordinary"))?;
        std::os::unix::fs::symlink(&protected, src.join("redirect"))?;
        assert!(open().is_err());
        fs::remove_file(src.join("redirect"))?;
        fs::write(src.join(".env"), "secret")?;
        assert!(open().is_err());
        assert!(FolderSource::open_at(&src, &[file.as_path()], None, profile).is_err());
        Ok(())
    }
}
