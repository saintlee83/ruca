//! Same-store Git lineage. Paths identify wire rows; separate IDs identify physical incarnations.
use super::*;
use cap_fs_ext::{DirExt, MetadataExt};
use cap_std::fs::Metadata;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

#[derive(Clone, Deserialize, Serialize, Eq, Hash, PartialEq)]
pub(crate) struct FileId {
    dev: u64,
    ino: u64,
    born: Duration,
}
impl FileId {
    pub(crate) fn from(m: Metadata) -> io::Result<Self> {
        let born = m
            .created()?
            .into_std()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?;
        Ok(Self {
            dev: m.dev(),
            ino: m.ino(),
            born,
        })
    }
}
#[derive(Clone, Deserialize, Serialize, Eq, Hash, PartialEq)]
pub struct Checkout {
    root: FileId,
    common: FileId,
    admin: Option<FileId>,
}

fn pointer(base: &Path, raw: &str, separate: bool) -> io::Result<PathBuf> {
    let path = base.join(raw.strip_suffix('\n').unwrap_or(raw).trim_end_matches('\r'));
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::ParentDir => {
                if !result.pop() {
                    return Err(invalid("Invalid Git administration path"));
                }
            }
            std::path::Component::CurDir => (),
            other => result.push(other.as_os_str()),
        }
    }
    // An external gitfile may use relative paths. Normalizing "link/.."
    // lexically must never bind metadata to a different directory than Git.
    if separate && crate::canonical_path(&path)? != result {
        return Err(invalid("Redirected Git administration path"));
    }
    Ok(result)
}

fn git_file(dir: &cap_std::fs::Dir, path: &Path, separate: bool) -> io::Result<PathBuf> {
    let contents = crate::repo_hooks::read_single_config(dir, ".git", 8192)?
        .ok_or_else(|| invalid("Missing Git worktree entry"))?;
    let target = contents
        .strip_prefix("gitdir: ")
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| invalid("Expected a Git worktree pointer"))?;
    pointer(path, target, separate)
}

impl Checkout {
    /// During a move the old Git pointers need not resolve. Only the three
    /// directories of the previously recorded linked checkout may be used.
    pub(crate) fn matches_relocated(
        &self,
        working: &FileId,
        common: &FileId,
        admin: &FileId,
    ) -> bool {
        &self.root == working && &self.common == common && self.admin.as_ref() == Some(admin)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(super) fn matches_dir(
        &self,
        dir: &cap_std::fs::Dir,
        part: super::recovery::Part,
    ) -> io::Result<bool> {
        use super::recovery::Part;
        let id = FileId::from(dir.dir_metadata()?)?;
        Ok(match part {
            Part::Working => id == self.root,
            Part::Common => id == self.common,
            Part::Admin => Some(&id) == self.admin.as_ref(),
        })
    }
    pub(super) fn is_admin(&self, dir: &cap_std::fs::Dir) -> io::Result<bool> {
        Ok(self.admin == Some(FileId::from(dir.dir_metadata()?)?))
    }
    /// Resolve the real Git root of the owner's actual working directory.
    pub fn enclosing(path: &Path) -> io::Result<Option<PathBuf>> {
        git::root(path)
    }
    pub fn read(project: &Path, path: &Path) -> io::Result<Self> {
        Self::identify(project, path, false)
    }

    /// Reference metadata can describe a separate Git directory. It cannot
    /// authorize moving, restoring or otherwise managing that directory.
    pub(crate) fn for_references(project: &Path, path: &Path) -> io::Result<Self> {
        Self::identify(project, path, true)
    }

    fn identify(project: &Path, path: &Path, references: bool) -> io::Result<Self> {
        let dir = crate::index::scoped::root(path)?;
        let primary = crate::index::scoped::root(project)?;
        let bare = git::is_bare(project);
        let separate = !bare && primary.symlink_metadata(".git")?.is_file();
        let (common, common_path) = if bare {
            (primary, project.to_owned())
        } else if separate {
            if !references {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "The primary Git directory is stored separately",
                ));
            }
            let location = git_file(&primary, project, true)?;
            let common = crate::index::scoped::root(&location)?;
            // A pointer to another linked worktree's private admin area
            // must not stand in for the registered primary.
            match common.symlink_metadata("commondir") {
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e),
                Ok(_) => return Err(invalid("Expected the primary Git directory")),
            }
            (common, location)
        } else {
            (primary.open_dir_nofollow(".git")?, project.join(".git"))
        };
        let admin = if path == project {
            None
        } else {
            let admin = git_file(&dir, path, separate)?;
            if admin.parent() != Some(common_path.join("worktrees").as_path()) {
                return Err(invalid(
                    "Expected a worktree in the registered Git administration directory",
                ));
            }
            let leaf = admin
                .file_name()
                .ok_or_else(|| invalid("Missing Git worktree name"))?;
            let handle = common
                .open_dir_nofollow("worktrees")?
                .open_dir_nofollow(leaf)?;
            let back = crate::repo_hooks::read_single_config(&handle, "gitdir", 8192)?
                .ok_or_else(|| invalid("Missing Git worktree backpointer"))?;
            if pointer(&admin, &back, separate)? != path.join(".git") {
                return Err(invalid("Git worktree backpointer changed"));
            }
            if separate {
                let shared = crate::repo_hooks::read_single_config(&handle, "commondir", 8192)?
                    .ok_or_else(|| invalid("Missing Git common directory pointer"))?;
                if pointer(&admin, &shared, true)? != common_path {
                    return Err(invalid("Git worktree belongs to a different repository"));
                }
            }
            Some(FileId::from(handle.dir_metadata()?)?)
        };
        Ok(Self {
            root: FileId::from(dir.dir_metadata()?)?,
            common: FileId::from(common.dir_metadata()?)?,
            admin,
        })
    }
}
#[derive(Deserialize, Serialize)]
struct Instance {
    id: String,
    checkout: Checkout,
}
#[derive(Deserialize, Serialize)]
struct Edge {
    child_id: String,
    parent_id: String,
    parent: PathBuf,
    created_at: u64,
    #[serde(default)]
    source: ParentSource,
}
#[derive(Default, Deserialize, Serialize)]
pub(crate) struct Registry {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) folders: BTreeMap<PathBuf, crate::folders::worktrees::Attachment>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) origins: BTreeMap<PathBuf, super::origins::Origin>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) reference_checkouts: BTreeMap<PathBuf, Checkout>,
    nodes: BTreeMap<PathBuf, Instance>,
    edges: BTreeMap<PathBuf, Edge>,
}

impl Registry {
    /// Preserve links to the same physical checkout when its main folder moves.
    pub(crate) fn move_checkout(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        use crate::reconnect::rekey;
        rekey(&mut self.nodes, from, to)?;
        rekey(&mut self.edges, from, to)?;
        rekey(&mut self.folders, from, to)?;
        rekey(&mut self.origins, from, to)?;
        rekey(&mut self.reference_checkouts, from, to)?;
        for edge in self.edges.values_mut() {
            if edge.parent == from {
                edge.parent = to.to_owned();
            }
        }
        Ok(())
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(super) fn restore_node(&mut self, path: &Path, original: &Checkout, restored: Checkout) {
        if let Some(owner) = self.reference_checkouts.get_mut(path)
            && owner == original
        {
            *owner = restored.clone();
        }
        if let Some(attachment) = self.folders.get_mut(path)
            && &attachment.checkout == original
        {
            attachment.checkout = restored.clone();
        }
        if let Some(origin) = self.origins.get_mut(path)
            && &origin.checkout == original
        {
            origin.checkout = restored.clone();
        }
        let Some(node) = self.nodes.get(path) else {
            return;
        };
        if &node.checkout != original {
            return;
        }
        let previous = node.id.clone();
        let next = self.bind(path, restored);
        if let Some(edge) = self.edges.get_mut(path)
            && edge.child_id == previous
        {
            edge.child_id = next;
        }
    }
    fn bind(&mut self, path: &Path, checkout: Checkout) -> String {
        if let Some(existing) = self.nodes.get(path)
            && existing.checkout == checkout
        {
            return existing.id.clone();
        }
        let id = Uuid::new_v4().to_string();
        self.nodes.insert(
            path.to_owned(),
            Instance {
                id: id.clone(),
                checkout,
            },
        );
        id
    }
    pub(super) fn set(
        &mut self,
        project: &Path,
        child: &Path,
        parent: Option<&Path>,
    ) -> io::Result<()> {
        let Some(parent) = parent else {
            self.edges.remove(child);
            return Ok(());
        };
        let pair = Checkout::read(project, child)
            .and_then(|from| Ok((from, Checkout::read(project, parent)?)));
        let (from, to) = match pair {
            Ok(value) => value,
            Err(e) if e.kind() == io::ErrorKind::Unsupported => {
                self.edges.remove(child);
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        self.record(child, parent, from, to, ParentSource::ExplicitCliFlag)
    }

    fn record(
        &mut self,
        child: &Path,
        parent: &Path,
        from: Checkout,
        to: Checkout,
        source: ParentSource,
    ) -> io::Result<()> {
        let child_id = self.bind(child, from);
        let parent_id = self.bind(parent, to);
        if let Some(edge) = self.edges.get_mut(child)
            && edge.parent == parent
            && edge.child_id == child_id
            && edge.parent_id == parent_id
        {
            edge.source = source;
            return Ok(());
        }
        let created_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_millis()
            .try_into()
            .map_err(io::Error::other)?;
        self.edges.insert(
            child.to_owned(),
            Edge {
                child_id,
                parent_id,
                parent: parent.to_owned(),
                created_at,
                source,
            },
        );
        Ok(())
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(super) fn bound_id(&self, path: &Path, checkout: &Checkout) -> Option<String> {
        self.nodes
            .get(path)
            .filter(|node| &node.checkout == checkout)
            .map(|node| node.id.clone())
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(super) fn owns(&self, path: &Path, id: &str, pin: &Checkout) -> bool {
        self.nodes
            .get(path)
            .is_some_and(|n| n.id == id && &n.checkout == pin)
    }
    fn current(&self, project: &Path, path: &Path) -> Option<&str> {
        let saved = self.nodes.get(path)?;
        (Checkout::read(project, path).ok()? == saved.checkout).then_some(saved.id.as_str())
    }
    pub(crate) fn current_ids<'a>(
        &self,
        project: &Path,
        paths: impl Iterator<Item = &'a PathBuf>,
    ) -> BTreeMap<PathBuf, String> {
        paths
            .filter_map(|p| {
                self.current(project, p)
                    .map(|id| (p.clone(), id.to_owned()))
            })
            .collect()
    }
    pub(super) fn parent<'a>(
        &self,
        ids: &BTreeMap<PathBuf, String>,
        path: &Path,
        raw: Option<&'a Path>,
    ) -> Option<&'a Path> {
        let parent = raw?;
        if let Some(edge) = self.edges.get(path)
            && (parent != edge.parent
                || ids.get(path) != Some(&edge.child_id)
                || ids.get(parent) != Some(&edge.parent_id))
        {
            return None;
        }
        Some(parent)
    }
    pub(crate) fn annotate(
        &self,
        ids: &BTreeMap<PathBuf, String>,
        path: &Path,
        metadata: &mut crate::workspace_meta::Metadata,
    ) {
        metadata.instance_id = ids.get(path).cloned();
        if self.parent(ids, path, metadata.parent.as_deref()).is_none() {
            metadata.parent = None;
        }
    }
    pub(super) fn forget(&mut self, path: &Path) {
        self.reference_checkouts.remove(path);
        self.folders.remove(path);
        self.origins.remove(path);
        self.nodes.remove(path);
        self.edges.remove(path);
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ParentSource {
    #[default]
    ExplicitCliFlag,
    EnvWorkspace,
    TerminalContext,
    CwdContext,
}

/// A parent selected before Git creates the child. Kept tied to one registration and checkout.
pub struct CreateParent {
    path: PathBuf,
    reference: CallerParent,
    source: ParentSource,
}

impl CreateParent {
    pub fn prepare(
        store: &Store,
        project: &Project,
        path: &Path,
        reference: CallerParent,
        source: ParentSource,
    ) -> io::Result<Self> {
        if reference.workspace_key
            != format!("worktree:{}::{}", project.runtime_id(), path.display())
            || store.published_caller_parent(path)?.as_ref() != Some(&reference)
        {
            return Err(invalid("The chosen parent changed before creation"));
        }
        Ok(Self {
            path: path.to_owned(),
            reference,
            source,
        })
    }

    pub fn record(
        &self,
        store: &Store,
        project: &Project,
        child: &Workspace,
        root: &cap_std::fs::Dir,
    ) -> io::Result<()> {
        store.change_catalog(|c| {
            let p = &c.projects[project_index(&c.projects, &project.path)?];
            let (active, _) = Store::partition_catalog_workspaces(c, p)?;
            if p.kind != ProjectKind::Git
                || c.lineage_store_id.as_ref() != Some(&self.reference.installation_id)
                || !active.iter().any(|w| w.path == self.path)
                || !active.iter().any(|w| {
                    !w.is_main
                        && w.path == child.path
                        && w.branch == child.branch
                        && w.head == child.head
                })
            {
                return Err(invalid(
                    "The repository, active checkouts or newly created branch changed",
                ));
            }
            Store::check_lineage_cycle(c, p, &active, &child.path, &self.path)?;
            let from = Checkout::read(&p.path, &child.path)?;
            let to = Checkout::read(&p.path, &self.path)?;
            let registry = c
                .worktree_lineage
                .get_mut(&p.path)
                .ok_or_else(|| invalid("Parent registration changed"))?;
            if from.root != FileId::from(root.dir_metadata()?)?
                || child.path == self.path
                || !registry
                    .nodes
                    .get(&self.path)
                    .is_some_and(|n| n.id == self.reference.instance_id && n.checkout == to)
            {
                return Err(invalid(
                    "The parent or new checkout's physical identity changed",
                ));
            }
            let metadata = c
                .metadata
                .entry(p.path.clone())
                .or_default()
                .entry(child.path.clone())
                .or_default();
            if metadata.parent.is_some() {
                return Err(invalid("The destination already has saved parent metadata"));
            }
            registry.record(&child.path, &self.path, from, to, self.source)?;
            metadata.parent = Some(self.path.clone());
            Ok(())
        })
    }
}
/// A published local Git identity. The workspace key is stable across reads;
/// removing the registration or replacing the physical checkout invalidates its instance.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallerParent {
    pub installation_id: String,
    pub workspace_key: String,
    pub instance_id: String,
}

impl Store {
    /// Explicitly publish a local active checkout for caller inference. Reads never mint IDs.
    pub fn publish_caller_parent(
        &self,
        project: &Project,
        path: &Path,
        pin: &Checkout,
    ) -> io::Result<CallerParent> {
        self.change_catalog(|c| {
            let p = &c.projects[project_index(&c.projects, &project.path)?];
            if p.kind != ProjectKind::Git
                || !Self::partition_catalog_workspaces(c, p)?
                    .0
                    .iter()
                    .any(|w| w.path == path)
            {
                return Err(invalid("Choose an active registered Git checkout"));
            }
            let checkout = Checkout::read(&p.path, path)?;
            if &checkout != pin {
                return Err(invalid("Git checkout changed before publication"));
            }
            let instance_id = c
                .worktree_lineage
                .entry(p.path.clone())
                .or_default()
                .bind(path, checkout);
            let installation_id = c
                .lineage_store_id
                .get_or_insert_with(|| Uuid::new_v4().to_string())
                .clone();
            Ok(CallerParent {
                installation_id,
                workspace_key: format!("worktree:{}::{}", p.runtime_id(), path.display()),
                instance_id,
            })
        })
    }
    /// Read one exact path from one catalog snapshot. Matching multiple registrations is ambiguous.
    pub fn published_caller_parent(&self, path: &Path) -> io::Result<Option<CallerParent>> {
        let c = self.catalog()?;
        let Some(installation) = &c.lineage_store_id else {
            return Ok(None);
        };
        let mut found = None;
        for (root, registry) in &c.worktree_lineage {
            if !registry.nodes.contains_key(path) {
                continue;
            }
            let p = &c.projects[project_index(&c.projects, root)?];
            if p.kind != ProjectKind::Git
                || !Self::partition_catalog_workspaces(&c, p)?
                    .0
                    .iter()
                    .any(|w| w.path == path)
            {
                continue;
            }
            let Some(instance) = registry.current(root, path) else {
                continue;
            };
            if found.is_some() {
                return Ok(None);
            }
            found = Some(CallerParent {
                installation_id: installation.clone(),
                workspace_key: format!("worktree:{}::{}", p.runtime_id(), path.display()),
                instance_id: instance.to_owned(),
            });
        }
        Ok(found)
    }
}
impl Store {
    /// The owner's store has its own persistent ID even when no cross-store parent exists.
    pub fn lineage_store_id(&self) -> io::Result<String> {
        if let Some(id) = self.catalog()?.lineage_store_id {
            return Ok(id);
        }
        self.change_catalog(|catalog| {
            Ok(catalog
                .lineage_store_id
                .get_or_insert_with(|| Uuid::new_v4().to_string())
                .clone())
        })
    }
    /// Merge only active, explicitly bound edges for the selected projects and checkout paths.
    pub fn lineage_list(
        &self,
        selected: &BTreeMap<PathBuf, BTreeSet<PathBuf>>,
    ) -> io::Result<Value> {
        let installation = self.lineage_store_id()?;
        let c = self.catalog()?;
        let mut lineage = serde_json::Map::new();
        let mut scoped = serde_json::Map::new();
        for (root, visible) in selected {
            let p = &c.projects[project_index(&c.projects, root)?];
            let Some(registry) = c.worktree_lineage.get(root) else {
                continue;
            };
            let active: BTreeSet<_> = Self::partition_catalog_workspaces(&c, p)?
                .0
                .into_iter()
                .map(|w| w.path)
                .collect();
            let rid = p.runtime_id();
            for (child, e) in &registry.edges {
                if ![child, &e.parent]
                    .into_iter()
                    .all(|p| active.contains(p) && visible.contains(p))
                {
                    continue;
                }
                if c.metadata
                    .get(root)
                    .and_then(|m| m.get(child))
                    .and_then(|m| m.parent.as_ref())
                    != Some(&e.parent)
                    || registry.current(root, child) != Some(&e.child_id)
                    || registry.current(root, &e.parent) != Some(&e.parent_id)
                {
                    continue;
                }
                let child = format!("{rid}::{}", child.display());
                let parent = format!("{rid}::{}", e.parent.display());
                let capture = json!({"source":e.source,"confidence":if e.source == ParentSource::ExplicitCliFlag {"explicit"} else {"inferred"}});
                lineage.insert(child.clone(),json!({"worktreeId":child,"worktreeInstanceId":e.child_id,"parentWorktreeId":parent,"parentWorktreeInstanceId":e.parent_id,"origin":"cli","capture":capture,"createdAt":e.created_at}));
                let child = format!("worktree:{child}");
                let parent = format!("worktree:{parent}");
                scoped.insert(child.clone(),json!({"childWorkspaceKey":child,"childInstanceId":e.child_id,"parentWorkspaceKey":parent,"parentInstanceId":e.parent_id,"origin":"cli","capture":capture,"createdAt":e.created_at}));
            }
        }
        Ok(
            json!({"lineage":lineage,"workspaceLineage":scoped,"crossStoreLineage":{},"installationId":installation}),
        )
    }
}
