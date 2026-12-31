//! Publish one owner-selected ordinary local checkout from a verified commit in a private Git view.
use super::{
    Answer, BAD, DENIED, Fault, INVALID,
    branch_create::{BranchWrites, dir_id, directory},
    branch_switch::{portable_component, run, valid_name, view::View},
};
use crate::{
    catalog::{repo_matches, worktree_row},
    shares::Shares,
    worktree_lineage::Grants,
};
use anyhow::{Context, Result, ensure};
use cap_fs_ext::DirExt;
use cap_std::fs::Dir;
use ruca_workspace::{
    Project, Store, Workspace,
    hook_inspection::source::checkout::CheckoutObjects,
    lineage::{CallerParent, Checkout, CreateParent, ParentSource},
};
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

const EXISTS: Fault = (
    "worktree_exists",
    "The approved branch, checkout directory or worktree registration already exists",
);
const PARTIAL: Fault = (
    "worktree_create_partial",
    "Inspect the approved branch, checkout directory and Git worktree registration on the owner host before retrying",
);
const MOVED: Fault = (
    "worktree_folder_changed",
    "The folder for new worktrees of this project changed. Restart the host with this grant to use it",
);
const LOCAL: Fault = (
    "worktree_create_unsupported",
    "Use the owner CLI for this checkout, platform or create option",
);

pub(crate) struct Grant {
    writes: BranchWrites,
    project: Project,
    name: String,
    commit: String,
    profile: PathBuf,
    supplied_project: PathBuf,
    parent_dir: PathBuf,
    parent_id: Handle,
    /// The project's own folder for new worktrees when the grant was given.
    folder: Option<PathBuf>,
}
fn absent(dir: &Dir, leaf: &str) -> Result<(), Fault> {
    match dir.symlink_metadata(leaf) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(EXISTS),
        Err(_) => Err(DENIED),
    }
}
fn new_file(dir: &Dir, leaf: &str, mut input: impl Read) -> Result<(), Fault> {
    let mut opts = cap_std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    let mut file = dir.open_with(leaf, &opts).map_err(|_| PARTIAL)?;
    io::copy(&mut input, &mut file)
        .and_then(|_| file.sync_all())
        .map_err(|_| PARTIAL)
}
fn pinned_dir(path: &Path) -> Result<Dir, Fault> {
    let root = path.ancestors().last().ok_or(DENIED)?;
    let mut dir = Dir::open_ambient_dir(root, cap_std::ambient_authority()).map_err(|_| DENIED)?;
    for part in path.strip_prefix(root).map_err(|_| DENIED)?.iter() {
        dir = dir.open_dir_nofollow(part).map_err(|_| DENIED)?;
    }
    Ok(dir)
}

impl Grant {
    pub fn open(
        store: &Store,
        fields: &[String],
        credentials: &[Option<&Path>],
    ) -> Result<Option<Self>> {
        if fields.is_empty() {
            return Ok(None);
        }
        ensure!(
            cfg!(any(target_os = "linux", target_os = "macos")),
            "Paired Git worktree creation requires exclusive directory rename on this host"
        );
        let [project, name, commit] = fields else {
            anyhow::bail!("Choose one project, checkout name and full commit")
        };
        ensure!(
            name.len() <= 96 && name.is_ascii() && !name.contains('/') && valid_name(name),
            "Choose a portable single-component local branch name"
        );
        let supplied_project = std::path::absolute(project)?;
        let project = store.get(&supplied_project)?;
        let profile = ruca_workspace::canonical_path(store.profile_dir())?;
        ensure!(
            project.kind == ruca_workspace::ProjectKind::Git && !project.path.starts_with(&profile),
            "Choose the registered primary Git repository"
        );
        let writes =
            BranchWrites::open(store, std::slice::from_ref(&supplied_project), credentials)?;
        let (pin, _, _) = writes
            .get(
                store,
                project
                    .path
                    .to_str()
                    .context("Expected a UTF-8 project path")?,
            )
            .map_err(|(_, s)| anyhow::anyhow!(s))?;
        let repo = pin.repository().map_err(|(_, s)| anyhow::anyhow!(s))?;
        let id = super::oid(&repo, commit)
            .map_err(|_| anyhow::anyhow!("Choose the full hexadecimal commit ID"))?;
        ensure!(
            id.to_string() == *commit && repo.find_commit(id).is_ok(),
            "Choose a local commit at startup"
        );
        let folder = store.repo_settings(&project.path)?.worktree_folder;
        let parent_dir = match store.own_worktree_root(&project)? {
            Some(root) => root,
            None => {
                let managed = ruca_sessions::owner_directory(&profile.join("worktrees"))?;
                ruca_sessions::owner_directory(
                    &managed.join(
                        project
                            .path
                            .file_name()
                            .context("Expected a repository basename")?,
                    ),
                )?
            }
        };
        let parent_id = dir_id(
            &pinned_dir(&parent_dir)
                .map_err(|_| anyhow::anyhow!("Invalid managed checkout directory"))?,
        )
        .map_err(|_| anyhow::anyhow!("Could not bind managed checkout directory"))?;
        Ok(Some(Self {
            writes,
            project,
            name: name.clone(),
            commit: commit.clone(),
            parent_dir,
            parent_id,
            folder,
            profile,
            supplied_project,
        }))
    }

    pub fn create(
        &self,
        store: &Store,
        parents: &Grants,
        terminals: &Shares,
        mut params: Value,
    ) -> Answer {
        let p = params.as_object_mut().ok_or(INVALID)?;
        let repo = p
            .remove("repo")
            .and_then(|v| v.as_str().map(str::to_owned))
            .ok_or(INVALID)?;
        let supplied_path =
            Path::new(repo.strip_prefix("path:").unwrap_or(&repo)) == self.supplied_project;
        if !(repo_matches(&self.project, &repo) || supplied_path)
            || p.remove("name").as_ref().and_then(Value::as_str) != Some(&self.name)
        {
            return Err(DENIED);
        }
        for (key, expected) in [
            ("displayName", self.name.as_str()),
            ("displayNameKind", "user"),
            ("branchNameOverride", &self.name),
            ("baseBranch", &self.commit),
            ("branchIntent", "create-exact"),
        ] {
            if p.remove(key).is_some_and(|v| v.as_str() != Some(expected)) {
                return Err(LOCAL);
            }
        }
        for key in ["runHooks", "activate", "nameWasGenerated"] {
            if p.remove(key).is_some_and(|v| v.as_bool() != Some(false)) {
                return Err(LOCAL);
            }
        }
        let no_parent = p
            .remove("noParent")
            .map(|v| v.as_bool().ok_or(INVALID))
            .transpose()?
            .unwrap_or(false);
        let mut explicit = None;
        for key in ["parentWorktree", "parentWorkspace"] {
            if let Some(value) = p.remove(key) {
                if no_parent || explicit.is_some() {
                    return Err(INVALID);
                }
                explicit = Some(value.as_str().ok_or(INVALID)?.to_owned());
            }
        }
        let mut warnings = Vec::new();
        if let Some(provenance) = p.remove("cliProvenanceRequest") {
            let value = provenance.as_object().ok_or(INVALID)?;
            if value.iter().any(|(key, v)| {
                key != "callerTerminalHandle"
                    || v.as_str()
                        .is_none_or(|s| s.len() > 8192 || s.chars().any(char::is_control))
            }) {
                return Err(INVALID);
            }
            warnings.push(json!({"code":"CLI_PROVENANCE_UNAVAILABLE","message":"This runtime does not record descriptive CLI provenance."}));
        }
        if p.contains_key("comment") {
            return Err(LOCAL);
        }
        let context: ruca_remote::CallerContext =
            serde_json::from_value(params).map_err(|_| INVALID)?;
        if !context.valid() {
            return Err(INVALID);
        }
        let hints = context.env_parent_workspace.is_some()
            || context.caller_terminal_handle.is_some()
            || context.cwd_parent_worktree.is_some();
        let mut chosen = None;
        if let Some(selector) = explicit.as_ref() {
            let result =
                parents.caller_parent(store, terminals, json!({"envParentWorkspace":selector}))?;
            chosen = Some(self.parent(store, &result, ParentSource::ExplicitCliFlag)?);
        } else if !no_parent && hints {
            let result = parents.caller_parent(store, terminals, json!(context))?;
            if result.get("parent").is_some() {
                let source =
                    serde_json::from_value(result["source"].clone()).map_err(|_| INVALID)?;
                chosen = Some(self.parent(store, &result, source)?);
            } else {
                if context.cwd_parent_ambiguous
                    && result["reason"] == ruca_remote::MissingParent::AmbiguousDirectory.reason()
                {
                    return Err(INVALID);
                }
                warnings.push(
                    json!({"code":"LINEAGE_PARENT_CONTEXT_MISSING","message":result["reason"]}),
                );
            }
        }
        let selector = self.project.path.to_str().ok_or(DENIED)?;
        let (pin, project, _) = self.writes.get(store, selector)?;
        let verify = || {
            self.writes.get(store, selector)?;
            let now = store
                .repo_settings(&self.project.path)
                .map_err(|_| DENIED)?;
            if now.worktree_folder != self.folder {
                return Err(MOVED);
            }
            if ruca_workspace::canonical_path(store.profile_dir()).map_err(|_| DENIED)?
                != self.profile
            {
                return Err(DENIED);
            }
            crate::files::check_root(&pin.share)?;
            pin.share.active(store)?;
            let destination = self.parent_dir.join(&self.name);
            let administration = self.project.path.join(".git/worktrees").join(&self.name);
            if store.list().map_err(|_| DENIED)?.iter().any(|p| {
                p.path != self.project.path
                    && (p.path.starts_with(&destination)
                        || destination.starts_with(&p.path)
                        || p.path.starts_with(&administration)
                        || administration.starts_with(&p.path))
            }) {
                return Err(DENIED);
            }
            let dir = pinned_dir(&self.parent_dir)?;
            if dir_id(&dir)? != self.parent_id {
                return Err(DENIED);
            }
            Ok(dir)
        };
        let dest = verify()?;
        absent(&dest, &self.name)?;
        let repo = pin.repository()?;
        let oid = super::oid(&repo, &self.commit)?;
        let branch = format!("refs/heads/{}", self.name);
        if repo.find_reference(&branch).is_ok() {
            return Err(EXISTS);
        }
        let objects =
            CheckoutObjects::for_new_worktree(pin.hook_source(&repo)?, store.profile_dir(), oid)
                .map_err(|_| LOCAL)?;
        let mut spellings = BTreeMap::new();
        for path in objects.paths.keys() {
            let mut prefix = String::new();
            let mut spelling = PathBuf::new();
            for part in path.split('/') {
                prefix.push('/');
                prefix.push_str(&portable_component(part)?);
                spelling.push(part);
                if spellings
                    .insert(prefix.clone(), spelling.clone())
                    .is_some_and(|prev| prev != spelling)
                {
                    return Err(LOCAL);
                }
            }
        }
        let stage_in = |parent: &Path| {
            tempfile::Builder::new()
                .prefix(".ruca-worktree-")
                .tempdir_in(parent)
                .map_err(|_| BAD)
        };
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut stage = stage_in(&self.profile)?;
        #[cfg(unix)]
        {
            use cap_fs_ext::MetadataExt;
            if pinned_dir(stage.path())?
                .dir_metadata()
                .map_err(|_| BAD)?
                .dev()
                != dest.dir_metadata().map_err(|_| DENIED)?.dev()
            {
                // The project's own folder can be on another disk, where a rename has to start.
                stage = stage_in(&self.parent_dir)?;
            }
        }
        let checkout = stage.path().join("checkout");
        fs::create_dir(&checkout).map_err(|_| BAD)?;
        let view = View::open(pin, &repo, store, [(&branch, oid), (&branch, oid)])?;
        let mut cmd = view.command(objects.path());
        cmd.current_dir(&checkout);
        if !run(cmd, &["read-tree", "--reset", "-u", &self.commit], false)?.0 {
            return Err(LOCAL);
        }
        let child = Workspace {
            path: self.parent_dir.join(&self.name),
            branch: Some(self.name.clone()),
            head: Some(self.commit.clone()),
            is_main: false,
        };
        let admin_path = project.path.join(".git/worktrees").join(&self.name);
        let work = pinned_dir(&checkout)?;
        new_file(
            &work,
            ".git",
            format!("gitdir: {}\n", admin_path.display()).as_bytes(),
        )?;
        let common = Dir::from_std_file(pin.common.as_file().try_clone().map_err(|_| DENIED)?);
        let admins = directory(&common, &["worktrees"], true, &self.writes.protected)?;
        absent(&admins, &self.name)?;
        absent(&verify()?, &self.name)?;
        self.writes.create_branch(
            store,
            &json!({"worktree":selector,"name":self.name,"startPoint":self.commit}),
        )?;
        let publish = || -> Result<Value, Fault> {
            let admin_parent = directory(&common, &["worktrees"], false, &self.writes.protected)?;
            if dir_id(&admin_parent)? != dir_id(&admins)? {
                return Err(DENIED);
            }
            admins.create_dir(&self.name).map_err(|_| PARTIAL)?;
            let admin = admins.open_dir_nofollow(&self.name).map_err(|_| PARTIAL)?;
            new_file(&admin, "commondir", &b"../..\n"[..])?;
            new_file(&admin, "HEAD", format!("ref: {branch}\n").as_bytes())?;
            new_file(
                &admin,
                "index",
                fs::File::open(view.path().join("index")).map_err(|_| PARTIAL)?,
            )?;
            verify()?;
            publish_directory(&pinned_dir(stage.path())?, &dest, &self.name)?;
            new_file(
                &admin,
                "gitdir",
                format!("{}\n", child.path.join(".git").display()).as_bytes(),
            )?;
            verify()?;
            if dir_id(&pinned_dir(&child.path)?)? != dir_id(&work)?
                || dir_id(&pinned_dir(&admin_path)?)? != dir_id(&admin)?
            {
                return Err(PARTIAL);
            }
            if !store
                .workspaces(project, false)
                .map_err(|_| PARTIAL)?
                .iter()
                .any(|w| {
                    !w.is_main
                        && w.path == child.path
                        && w.branch == child.branch
                        && w.head == child.head
                })
            {
                return Err(PARTIAL);
            }
            let current = Checkout::read(&project.path, &child.path).map_err(|_| PARTIAL)?;
            let mut lineage = Value::Null;
            let mut scoped = Value::Null;
            let id = format!("{}::{}", project.runtime_id(), child.path.display());
            if let Some((plan, parent_path)) = chosen {
                plan.record(store, project, &child, &work)
                    .map_err(|_| PARTIAL)?;
                let all = store
                    .lineage_list(&BTreeMap::from([(
                        project.path.clone(),
                        BTreeSet::from([child.path.clone(), parent_path]),
                    )]))
                    .map_err(|_| PARTIAL)?;
                lineage = all["lineage"][&id].clone();
                scoped = all["workspaceLineage"][format!("worktree:{id}")].clone();
                if lineage.is_null() {
                    return Err(PARTIAL);
                }
            }
            let identity = store
                .publish_caller_parent(project, &child.path, &current)
                .map_err(|_| PARTIAL)?;
            if store
                .record_new_branch_creation(
                    project,
                    &child,
                    &current,
                    ruca_workspace::lineage::CreationSource::Paired,
                )
                .is_err()
            {
                warnings.push(json!({"code":"WORKTREE_SOURCE_UNAVAILABLE","message":"The workspace was created but its source was not saved."}));
            }
            let mut row = worktree_row(&project.runtime_id(), project, &child);
            row["instanceId"] = identity.instance_id.into();
            row["lineage"] = lineage.clone();
            row["parentWorktreeId"] = lineage["parentWorktreeId"].clone();
            Ok(
                json!({"worktree":row,"lineage":lineage,"workspaceLineage":scoped,"crossStoreLineage":null,"warnings":warnings}),
            )
        };
        publish().map_err(|_| PARTIAL)
    }
    fn parent(
        &self,
        store: &Store,
        result: &Value,
        source: ParentSource,
    ) -> Result<(CreateParent, PathBuf), Fault> {
        let reference: CallerParent =
            serde_json::from_value(result["parent"].clone()).map_err(|_| DENIED)?;
        let prefix = format!("worktree:{}::", self.project.runtime_id());
        let path = PathBuf::from(
            reference
                .workspace_key
                .strip_prefix(&prefix)
                .ok_or(DENIED)?,
        );
        Ok((
            CreateParent::prepare(store, &self.project, &path, reference, source)
                .map_err(|_| DENIED)?,
            path,
        ))
    }
}
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn publish_directory(stage: &Dir, parent: &Dir, name: &str) -> Result<(), Fault> {
    rustix::fs::renameat_with(
        stage,
        "checkout",
        parent,
        name,
        rustix::fs::RenameFlags::NOREPLACE,
    )
    .map_err(|_| PARTIAL)
}
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn publish_directory(_: &Dir, _: &Dir, _: &str) -> Result<(), Fault> {
    Err(LOCAL)
}
