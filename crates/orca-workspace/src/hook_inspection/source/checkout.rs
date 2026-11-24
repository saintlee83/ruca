//! Supply native Git with only the two verified local snapshots needed for an approved checkout.
use super::{LocalGit, ObjectType, Oid, Path, io, objects::Objects, unsafe_storage};
use std::collections::{BTreeMap, HashSet};

pub struct CheckoutObjects {
    objects: Objects,
    pub paths: BTreeMap<String, [bool; 2]>,
}

impl CheckoutObjects {
    pub fn path(&self) -> &Path {
        self.objects.path()
    }

    pub fn open(git: LocalGit, profile: &Path, commits: [Oid; 2]) -> io::Result<Self> {
        Self::build(git, profile, &commits, false)
    }
    /// Bound expanded checkout bytes, including repeated references to the same blob.
    pub fn for_new_worktree(git: LocalGit, profile: &Path, commit: Oid) -> io::Result<Self> {
        Self::build(git, profile, &[commit], true)
    }
    fn build(
        git: LocalGit,
        profile: &Path,
        commits: &[Oid],
        bound_checkout: bool,
    ) -> io::Result<Self> {
        let mut objects = Objects::open(git.objects, git.format, profile)?;
        let mut paths = BTreeMap::new();
        let mut verified = HashSet::new();
        let mut budget = 128 * 1024 * 1024usize;
        let mut visits = 0;
        let mut expanded = 0u64;
        for (side, id) in commits.iter().copied().enumerate() {
            if verified.insert((id, ObjectType::Commit as i32)) {
                objects.verify(id, ObjectType::Commit, 4 * 1024 * 1024)?;
            }
            let tree = objects
                .repo
                .find_commit(id)
                .map_err(io::Error::other)?
                .tree_id();
            let mut todo = vec![(tree, String::new())];
            while let Some((id, parent)) = todo.pop() {
                if parent.len() > 4096 || parent.matches('/').count() >= 60 {
                    return Err(unsafe_storage());
                }
                if verified.insert((id, ObjectType::Tree as i32)) {
                    objects.verify(id, ObjectType::Tree, 4 * 1024 * 1024)?;
                }
                let entries = objects
                    .repo
                    .find_tree(id)
                    .map_err(io::Error::other)?
                    .iter()
                    .map(|e| {
                        Ok((
                            e.name().map_err(|_| unsafe_storage())?.to_owned(),
                            e.id(),
                            e.filemode_raw(),
                        ))
                    })
                    .collect::<io::Result<Vec<_>>>()?;
                visits += entries.len();
                if visits > 64_000 {
                    return Err(unsafe_storage());
                }
                for (name, id, mode) in entries {
                    let path = if parent.is_empty() {
                        name.clone()
                    } else {
                        format!("{parent}/{name}")
                    };
                    if mode == 0o040000 {
                        todo.push((id, path));
                        continue;
                    }
                    if !matches!(mode, 0o100644 | 0o100755) {
                        return Err(unsafe_storage());
                    }
                    if verified.insert((id, ObjectType::Blob as i32)) {
                        objects.verify(id, ObjectType::Blob, budget.min(16 * 1024 * 1024))?;
                        budget -= objects.repo.find_blob(id).map_err(io::Error::other)?.size();
                    }
                    if bound_checkout {
                        expanded +=
                            objects.repo.find_blob(id).map_err(io::Error::other)?.size() as u64;
                        if expanded > 128 * 1024 * 1024 {
                            return Err(unsafe_storage());
                        }
                    }
                    // A configured external driver or an encoding transform may be necessary for
                    // these files. The private Git view must never silently materialize raw bytes.
                    if name.eq_ignore_ascii_case(".gitattributes") {
                        let blob = objects.repo.find_blob(id).map_err(io::Error::other)?;
                        let attrs =
                            std::str::from_utf8(blob.content()).map_err(|_| unsafe_storage())?;
                        if attrs
                            .lines()
                            .filter(|l| !l.trim_start().starts_with('#'))
                            .any(|l| l.contains("filter") || l.contains("working-tree-encoding"))
                        {
                            return Err(unsafe_storage());
                        }
                    }
                    paths.entry(path).or_insert([false; 2])[side] = true;
                }
            }
        }
        Ok(Self { objects, paths })
    }
}
