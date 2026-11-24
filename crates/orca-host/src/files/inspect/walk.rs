//! The ignore matcher takes in-memory rules. It never opens an ignore file by an ambient path.
use super::{DENIED, Dir, Fault, Scope, UNREADABLE, single_file, valid_edit_name};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use std::{
    io::{ErrorKind, Read},
    time::{Duration, Instant},
};

pub(super) const OUTPUT_LIMIT: usize = 384 * 1024;
pub(super) const CAPACITY: Fault = (
    "result_too_large",
    "Shared file inspection reached its resource limit",
);

pub(super) struct Walk {
    entries: usize,
    directories: usize,
    ignore_bytes: usize,
    pub partial: bool,
    pub stop: bool,
    deadline: Instant,
    prune_caches: bool,
}

impl Walk {
    pub fn new() -> Self {
        Self {
            prune_caches: false,
            entries: 0,
            directories: 0,
            ignore_bytes: 0,
            partial: false,
            stop: false,
            deadline: Instant::now() + Duration::from_secs(3),
        }
    }

    pub fn exhaust(&mut self) {
        self.partial = true;
        self.stop = true;
    }
    pub fn expired(&mut self) -> bool {
        if Instant::now() >= self.deadline {
            self.exhaust();
        }
        self.stop
    }
    fn ignores(&mut self, dir: &Dir, path: &str) -> Result<Gitignore, Fault> {
        let mut rules = GitignoreBuilder::new(path);
        for name in [".gitignore", ".ignore", ".rgignore"] {
            match dir.symlink_metadata(name) {
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Ok(m) if m.is_file() => (),
                _ => return Err(UNREADABLE),
            }
            let file = single_file(dir, name)?;
            let mut input = String::new();
            file.take(32 * 1024 + 1)
                .read_to_string(&mut input)
                .map_err(|_| UNREADABLE)?;
            self.ignore_bytes += input.len();
            if input.len() > 32 * 1024 || self.ignore_bytes > 256 * 1024 {
                return Err(CAPACITY);
            }
            for line in input.lines() {
                rules.add_line(None, line).map_err(|_| UNREADABLE)?;
            }
        }
        rules.build().map_err(|_| UNREADABLE)
    }

    pub fn run(
        &mut self,
        scope: &Scope<'_>,
        include_ignored: bool,
        excludes: &[String],
        prune_caches: bool,
        mut visit: impl FnMut(&Dir, &str, &str, &mut Walk) -> Result<(), Fault>,
    ) -> Result<(), Fault> {
        self.prune_caches = prune_caches;
        let dir = scope.directory(&[])?.ok_or(DENIED)?;
        let mut rules = Vec::new();
        self.dir(
            scope,
            &dir,
            "",
            &[],
            if include_ignored {
                None
            } else {
                Some(&mut rules)
            },
            excludes,
            &mut visit,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn dir(
        &mut self,
        scope: &Scope<'_>,
        dir: &Dir,
        prefix: &str,
        parts: &[&str],
        mut rules: Option<&mut Vec<Gitignore>>,
        excludes: &[String],
        visit: &mut impl FnMut(&Dir, &str, &str, &mut Walk) -> Result<(), Fault>,
    ) -> Result<(), Fault> {
        self.directories += 1;
        if self.directories > 512 || Instant::now() >= self.deadline {
            self.partial = true;
            self.stop = true;
            return Ok(());
        }
        if parts.len() >= 64 {
            self.partial = true;
            return Ok(());
        }
        if let Some(rules) = &mut rules {
            match self.ignores(dir, prefix) {
                Ok(matcher) => rules.push(matcher),
                Err(_) => {
                    self.partial = true;
                    return Ok(());
                }
            }
        }
        let mut names = Vec::new();
        for entry in dir.entries().map_err(|_| UNREADABLE)? {
            if self.entries >= 8192 {
                // The entries already collected in this directory can still yield a partial reply.
                self.partial = true;
                break;
            }
            if self.expired() {
                break;
            }
            self.entries += 1;
            let entry = entry.map_err(|_| UNREADABLE)?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if valid_edit_name(&name) {
                names.push(name);
            }
        }
        names.sort_unstable();
        for name in names {
            if self.stop || Instant::now() >= self.deadline {
                self.partial = true;
                self.stop = true;
                break;
            }
            let path = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            if self.prune_caches
                && (matches!(
                    name.as_str(),
                    ".next"
                        | ".nuxt"
                        | ".cache"
                        | ".stably"
                        | ".vscode"
                        | ".idea"
                        | ".yarn"
                        | ".pnpm-store"
                        | ".terraform"
                        | ".docker"
                        | ".husky"
                        | ".npm"
                        | ".npm-global"
                        | ".gvfs"
                        | "node_modules"
                ) || name == "share" && prefix.rsplit('/').next() == Some(".local"))
            {
                continue;
            }
            if path.len() > 4096 {
                self.partial = true;
                continue;
            }
            if excludes.iter().any(|e| {
                path == *e
                    || path
                        .strip_prefix(e)
                        .is_some_and(|tail| tail.starts_with('/'))
            }) {
                continue;
            }
            let Ok(meta) = dir.symlink_metadata(&name) else {
                self.partial = true;
                continue;
            };
            if !(meta.is_file() || meta.is_dir()) {
                continue;
            }
            #[cfg(windows)]
            if cap_std::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0 {
                continue;
            }
            if rules.as_ref().is_some_and(|rules| {
                rules
                    .iter()
                    .rev()
                    .find_map(|rule| {
                        let m = rule.matched(&path, meta.is_dir());
                        if m.is_none() {
                            None
                        } else {
                            Some(m.is_ignore())
                        }
                    })
                    .unwrap_or(false)
            }) {
                continue;
            }
            if meta.is_dir() {
                if self.entries >= 8192 {
                    self.partial = true;
                    continue;
                }
                let Ok(Some(child)) = scope.child(dir, &name) else {
                    continue;
                };
                let mut child_parts = parts.to_vec();
                child_parts.push(&name);
                self.dir(
                    scope,
                    &child,
                    &path,
                    &child_parts,
                    rules.as_deref_mut(),
                    excludes,
                    visit,
                )?;
            } else {
                visit(dir, &name, &path, self)?;
            }
        }
        if let Some(rules) = rules {
            rules.pop();
        }
        scope.validate_dir(parts, dir)
    }
}
