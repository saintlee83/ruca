//! Durable name claims for automatically named linked Git checkouts.
use super::*;
use cap_fs_ext::{DirExt, MetadataExt};
use cap_std::fs::Dir;

// The public retired-tier watermark refers to this exact identifier set.
static POOL: std::sync::LazyLock<Vec<&'static str>> =
    std::sync::LazyLock::new(|| include_str!("retired_names/pool.txt").lines().collect());

fn canonical_tier(name: &str) -> Option<u32> {
    if POOL.binary_search(&name).is_ok() {
        return Some(1);
    }
    let (stem, suffix) = name.rsplit_once('-')?;
    let tier: u32 = suffix.parse().ok()?;
    (POOL.binary_search(&stem).is_ok()
        && suffix.len() <= 6
        && suffix.bytes().all(|b| b.is_ascii_digit())
        && !suffix.starts_with('0')
        && tier >= 2)
        .then_some(tier)
}
pub fn generated_name(name: &str) -> bool {
    if canonical_tier(name).is_some() {
        return true;
    }
    // Older clients retried a previously suffixed name (e.g. coral-2-3).
    let mut stem = name;
    let mut depth = 0;
    let mut tier = 1u32;
    while let Some((base, suffix)) = stem.rsplit_once('-') {
        let Ok(n) = suffix.parse::<u32>() else {
            return false;
        };
        if suffix.is_empty()
            || suffix.len() > 6
            || !suffix.bytes().all(|b| b.is_ascii_digit())
            || n < 2
            || n > 999_999 - tier + 1
        {
            return false;
        }
        depth += 1;
        tier += n - 1;
        stem = base;
        if POOL.binary_search(&stem).is_ok() {
            return depth > 1;
        }
    }
    false
}
fn at_tier(stem: &str, tier: u32) -> String {
    if tier == 1 {
        stem.to_owned()
    } else {
        format!("{stem}-{tier}")
    }
}

#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Registry {
    #[serde(default)]
    tiers: u32,
    #[serde(default)]
    names: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pending: BTreeSet<String>,
}
impl Registry {
    fn remember(&mut self, history: &BTreeSet<String>) {
        self.names.extend(
            history
                .iter()
                .filter(|n| generated_name(n) && canonical_tier(n).is_none_or(|t| t > self.tiers))
                .cloned(),
        );
        self.compact();
    }
    fn compact(&mut self) {
        while self.tiers < 999_999
            && self.names.len() >= POOL.len()
            && POOL
                .iter()
                .all(|n| self.names.contains(&at_tier(n, self.tiers + 1)))
        {
            self.tiers += 1;
            for n in POOL.iter() {
                self.names.remove(&at_tier(n, self.tiers));
            }
        }
    }
}
fn directory_id(dir: &Dir) -> io::Result<(u64, u64)> {
    let m = dir.dir_metadata()?;
    Ok((m.dev(), m.ino()))
}

impl Store {
    pub fn retirement_root(&self, p: &Project) -> io::Result<PathBuf> {
        Ok(canonical_path(&self.directory)?.join("worktrees").join(
            p.path.file_name().ok_or_else(|| {
                invalid("A filesystem-root checkout needs an explicit destination")
            })?,
        ))
    }
    fn open_name_parent(&self, p: &Project, create: bool) -> io::Result<Dir> {
        let mut dir = Dir::open_ambient_dir(
            canonical_path(&self.directory)?,
            cap_std::ambient_authority(),
        )?;
        let leaf = p
            .path
            .file_name()
            .ok_or_else(|| invalid("Expected a project basename"))?;
        for component in [std::ffi::OsStr::new("worktrees"), leaf] {
            if create
                && let Err(e) = dir.create_dir(component)
                && e.kind() != ErrorKind::AlreadyExists
            {
                return Err(e);
            }
            dir = dir.open_dir_nofollow(component)?;
        }
        Ok(dir)
    }

    /// A case-only alias counts only when the two names open the same managed directory.
    pub fn same_retirement_namespace(
        &self,
        p: &Project,
        other: &std::ffi::OsStr,
    ) -> io::Result<bool> {
        let root = self.retirement_root(p)?;
        let name = root.file_name().expect("managed root includes a name");
        if name == other {
            return Ok(true);
        }
        let (Some(name), Some(other)) = (name.to_str(), other.to_str()) else {
            return Ok(false);
        };
        if name.to_lowercase() != other.to_lowercase()
            || Path::new(other).file_name() != Some(std::ffi::OsStr::new(other))
        {
            return Ok(false);
        }
        let profile = Dir::open_ambient_dir(
            canonical_path(&self.directory)?,
            cap_std::ambient_authority(),
        )?;
        let Ok(managed) = profile.open_dir_nofollow("worktrees") else {
            return Ok(false);
        };
        let Ok(original) = managed
            .open_dir_nofollow(name)
            .and_then(|d| directory_id(&d))
        else {
            return Ok(false);
        };
        Ok(managed
            .open_dir_nofollow(other)
            .and_then(|d| directory_id(&d))
            .is_ok_and(|id| id == original))
    }
    fn name_namespace(
        &self,
        p: &Project,
        registries: &BTreeMap<String, Registry>,
    ) -> io::Result<String> {
        let root = self.retirement_root(p)?;
        let name = root
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| invalid("Expected a UTF-8 managed worktree parent"))?;
        if !registries.contains_key(name) {
            let folded = name.to_lowercase();
            for key in registries
                .keys()
                .filter(|other| other.to_lowercase() == folded)
            {
                if self.same_retirement_namespace(p, key.as_ref())? {
                    return Ok(key.clone());
                }
            }
        }
        Ok(name.to_owned())
    }

    /// Original RPC registry maps, keyed by the current project ID. Explicit names never expire.
    pub fn retired_names(
        &self,
        p: &Project,
        remembered: &BTreeSet<String>,
    ) -> io::Result<serde_json::Value> {
        let c = self.catalog()?;
        if !c
            .projects
            .iter()
            .any(|project| project.path == p.path && project.kind == p.kind)
        {
            return Err(invalid("Project is no longer registered"));
        }
        let mut registry = Registry::default();
        if p.kind == ProjectKind::Git {
            registry = c
                .retired_worktree_names
                .get(&self.name_namespace(p, &c.retired_worktree_names)?)
                .cloned()
                .unwrap_or_default();
            registry.remember(remembered);
        }
        registry.names.extend(
            registry
                .pending
                .into_iter()
                .filter(|name| canonical_tier(name).is_none_or(|tier| tier > registry.tiers)),
        );
        let id = p.runtime_id();
        Ok(
            serde_json::json!({"retiredNamesByRepo":{&id:registry.names},"retiredNameTiersByRepo":{&id:registry.tiers}}),
        )
    }

    pub fn create_named_automatically(
        &self,
        p: &Project,
        base: Option<&str>,
        preset: Option<&str>,
        remembered: &BTreeSet<String>,
    ) -> io::Result<Workspace> {
        self.create_automatic_parented(p, base, preset, remembered, None)
    }
    pub fn create_automatic_parented(
        &self,
        p: &Project,
        base: Option<&str>,
        preset: Option<&str>,
        remembered: &BTreeSet<String>,
        lineage: Option<&crate::lineage::CreateParent>,
    ) -> io::Result<Workspace> {
        if p.kind != ProjectKind::Git {
            return Err(invalid(
                "Automatic worktree creation requires a Git project",
            ));
        }
        let settings = self.repo_settings(&p.path)?;
        if preset.is_some_and(|n| !settings.sparse_presets.contains_key(n)) {
            return Err(invalid("Unknown sparse preset"));
        }
        let commit = repo_settings::resolve_base(
            p,
            base.or(settings.base_ref.as_deref()).unwrap_or("HEAD"),
        )?;
        let mut unavailable = BTreeSet::new();
        let missing = git::missing::missing(p)?
            .into_iter()
            .map(|row| row.workspace.path);
        for path in git::workspaces(p)?
            .into_iter()
            .map(|w| w.path)
            .chain(missing)
        {
            if let Some(s) = path.file_name().and_then(|s| s.to_str()) {
                unavailable.insert(s.to_lowercase());
            }
        }
        let refs = git::checked(
            git::git(&p.path)
                .args([
                    "for-each-ref",
                    "--format=%(refname)",
                    "refs/heads",
                    "refs/remotes",
                ])
                .output()?,
        )?;
        for line in refs.split(|b| *b == b'\n') {
            if let Ok(s) = std::str::from_utf8(line)
                && let Some(name) = s.strip_prefix("refs/heads/").or_else(|| {
                    s.strip_prefix("refs/remotes/")?
                        .split_once('/')
                        .map(|(_, b)| b)
                })
            {
                unavailable.insert(name.to_lowercase());
            }
        }
        let own = self.own_worktree_root(p)?;
        let open = |create| match &own {
            Some(root) => Dir::open_ambient_dir(root, cap_std::ambient_authority()),
            None => self.open_name_parent(p, create),
        };
        let root = match &own {
            Some(root) => root.clone(),
            None => self.retirement_root(p)?,
        };
        let parent = open(true)?;
        let original = directory_id(&parent)?;
        let same_parent = || {
            open(false)
                .and_then(|d| directory_id(&d))
                .is_ok_and(|id| id == original)
        };
        for entry in parent.entries()? {
            if let Some(name) = entry?.file_name().to_str() {
                unavailable.insert(name.to_lowercase());
            }
        }
        let start = uuid::Uuid::new_v4().as_u128() as usize % POOL.len();
        // Commit the claim before Git can create a cwd. A killed creator can spend one unused
        // name, but another operator will never be handed a cwd with an ambiguous history.
        let (namespace, name) = self.change_catalog(|c| {
            if !c
                .projects
                .iter()
                .any(|project| project.path == p.path && project.kind == p.kind)
                || c.archived
                    .get(&p.path)
                    .is_some_and(|paths| paths.contains(&p.path))
            {
                return Err(invalid("Choose an active registered Git project"));
            }
            let namespace = self.name_namespace(p, &c.retired_worktree_names)?;
            let spent = c
                .retired_worktree_names
                .entry(namespace.clone())
                .or_default();
            spent.remember(remembered);
            for tier in spent.tiers.saturating_add(1)..=999_999 {
                for index in 0..POOL.len() {
                    let leaf = at_tier(POOL[(start + index) % POOL.len()], tier);
                    if !unavailable.contains(&leaf)
                        && !spent.names.contains(&leaf)
                        && spent.pending.insert(leaf.clone())
                    {
                        return Ok((namespace, leaf));
                    }
                }
            }
            Err(invalid("Automatic worktree names exhausted"))
        })?;
        let dest = root.join(&name);
        if !same_parent() {
            return Err(invalid(format!(
                "Managed checkout directory changed; inspecting the reserved name {name} is required"
            )));
        }
        let result =
            self.create_worktree_parented(p, &name, Some(&dest), Some(&commit), preset, lineage);
        let automatic = result
            .as_ref()
            .ok()
            .filter(|row| {
                row.path == dest
                    && row.branch.as_deref() == Some(&name)
                    && row.head.as_deref() == Some(&commit)
            })
            .and_then(|row| crate::lineage::Checkout::read(&p.path, &row.path).ok());
        if !same_parent() {
            return Err(invalid(format!(
                "Managed checkout directory changed during creation; inspect the reserved name {name} and branch before retrying"
            )));
        }
        let untouched = result.is_err()
            && parent
                .symlink_metadata(&name)
                .is_err_and(|e| e.kind() == ErrorKind::NotFound)
            && git::git(&p.path)
                .args([
                    "show-ref",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{name}"),
                ])
                .status()
                .is_ok_and(|s| s.code() == Some(1));
        self.change_catalog(|catalog| {
            let spent = catalog.retired_worktree_names.get_mut(&namespace)
                .ok_or_else(||invalid("Missing name reservation"))?;
            if !spent.pending.remove(&name){
                return Err(invalid("Worktree name reservation lost"));
            }
            if !untouched && canonical_tier(&name).is_none_or(|tier|tier>spent.tiers) {
                spent.names.insert(name.clone());
                spent.compact();
            }
            if let (Ok(row),Some(pin))=(&result,&automatic) {
                crate::auto_name::remember(catalog,p,row,pin);
            }
            Ok(())
        })
        .map_err(|err|io::Error::other(format!(
            "Could not finalize reserved name {name}: {err}. Inspect {} and branch {name} before retrying.",dest.display()
        )))?;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retired_names_fold_only_complete_consecutive_public_tiers() {
        assert_eq!(POOL.len(), 552);
        assert!(POOL.windows(2).all(|pair| pair[0] < pair[1]));
        let mut r = Registry::default();
        let mut names: BTreeSet<_> = POOL
            .iter()
            .flat_map(|n| [at_tier(n, 1), at_tier(n, 2)])
            .collect();
        names.remove("nautilus");
        names.extend([
            "coral-2-3".into(),
            "coral-4".into(),
            "user-private-label".into(),
        ]);
        r.remember(&names);
        assert_eq!(r.tiers, 0);
        assert!(!r.names.contains("user-private-label"));
        r.remember(&BTreeSet::from(["nautilus".into()]));
        assert_eq!(r.tiers, 2);
        assert_eq!(
            r.names,
            BTreeSet::from(["coral-2-3".into(), "coral-4".into()])
        );
        for invalid in [
            "coral-1",
            "coral-02",
            "coral-+2",
            "coral-999999-2",
            "coral-1000000",
            "custom",
            "coral-2-1",
        ] {
            assert!(!generated_name(invalid), "{invalid}");
        }
        assert!(generated_name("coral-2-999998"));
    }
}
