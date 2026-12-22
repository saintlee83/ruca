//! Existence probes use only directory handles the owner opened for this
//! purpose. Never canonicalize or stat an arbitrary client-supplied path.
use super::{
    DENIED, Fault, Handle, INVALID, Path, Scope, Store, Value, entry_exists, json, nested,
    valid_edit_name,
};
use crate::worktree_ps::Grant;
use std::{
    collections::BTreeMap,
    path::{Component, PathBuf},
};

pub(crate) struct Grants {
    roots: Vec<Grant>,
    protected: Vec<Handle>,
}

impl Grants {
    pub(crate) fn open(
        store: &Store,
        paths: &[PathBuf],
        credentials: &[Option<&Path>],
    ) -> anyhow::Result<Self> {
        if paths.is_empty() {
            return Ok(Self {
                roots: Vec::new(),
                protected: Vec::new(),
            });
        }
        let (roots, protected) = Grant::capture_protected(store, paths, credentials, true)?;
        Ok(Self { roots, protected })
    }

    pub(crate) fn enabled(&self) -> bool {
        !self.roots.is_empty()
    }

    // Prefer an explicitly granted child over a grant for its parent.
    fn resolve<'a>(&self, path: &'a Path) -> Option<(usize, &'a Path)> {
        if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
            return None;
        }
        self.roots
            .iter()
            .enumerate()
            .filter_map(|(index, grant)| {
                let share = &grant.share;
                [&share.path, &share.supplied_path, &share.session_cwd]
                    .into_iter()
                    .filter(|prefix| prefix.is_absolute())
                    .filter_map(|prefix| path.strip_prefix(prefix).ok())
                    .min_by_key(|suffix| suffix.components().count())
                    .map(|suffix| (index, suffix))
            })
            .min_by_key(|(_, suffix)| suffix.components().count())
    }

    pub(crate) fn query(&self, store: &Store, params: &Value) -> Result<Value, Fault> {
        if !self.enabled() {
            return Err(DENIED);
        }
        let fields = params.as_object().ok_or(INVALID)?;
        if fields
            .keys()
            .any(|key| !matches!(key.as_str(), "worktree" | "paths" | "filesOnly"))
        {
            return Err(INVALID);
        }
        let selector = params["worktree"].as_str().ok_or(INVALID)?;
        let selected = self
            .roots
            .iter()
            .position(|root| root.share.matches(selector))
            .ok_or(DENIED)?;
        let files_only = match params.get("filesOnly") {
            Some(value) => value.as_bool().ok_or(INVALID)?,
            None => false,
        };
        let paths = params["paths"]
            .as_array()
            .filter(|paths| paths.len() <= 128)
            .ok_or(INVALID)?;
        // Batch by root for one registration and nested workspace check per
        // directory tree, with another check before publishing any rows.
        let mut groups = BTreeMap::new();
        groups.insert(selected, Vec::new());
        let mut results = vec![json!({"error":"file_unavailable"}); paths.len()];
        for (i, path) in paths.iter().enumerate() {
            let raw = path
                .as_str()
                .filter(|s| s.len() <= 4096 && !s.contains('\0'))
                .ok_or(INVALID)?;
            if let Some((root, suffix)) = self.resolve(Path::new(raw)) {
                groups.entry(root).or_default().push((i, suffix));
            }
        }
        let mut checked = Vec::new();
        for (index, entries) in groups {
            let grant = &self.roots[index];
            grant.active(store)?;
            let scope = Scope {
                share: &grant.share,
                nested: nested(&grant.share, store)?,
                protected: &self.protected,
            };
            for (i, suffix) in entries {
                if let Ok(exists) = inspect(&scope, suffix, files_only) {
                    results[i] = json!({"exists":exists});
                }
            }
            checked.push((grant, scope.nested));
        }
        for (grant, previous) in checked {
            grant.active(store)?;
            if nested(&grant.share, store)?
                .iter()
                .any(|dir| !previous.contains(dir))
            {
                return Err(DENIED);
            }
        }
        Ok(Value::Array(results))
    }
}

fn inspect(scope: &Scope<'_>, suffix: &Path, files_only: bool) -> Result<bool, Fault> {
    let parts = suffix
        .iter()
        .map(|part| part.to_str().filter(|s| valid_edit_name(s)).ok_or(INVALID))
        .collect::<Result<Vec<_>, _>>()?;
    if parts.len() > 64 {
        return Err(INVALID);
    }
    if parts.is_empty() {
        return Ok(scope.directory(&[])?.is_some() && !files_only);
    }
    entry_exists(scope, &parts, files_only)
}
