//! Switch an approved clean checkout or advance its current branch to a reviewed tip.
use super::{
    Answer, BAD, DENIED, Fault, INVALID, Pinned,
    branch_create::{BranchWrites, dir_id, directory, logs_enabled},
    identity,
    lockfile::GitLock,
    path,
};
use cap_std::fs::Dir;
use git2::{Oid, Repository};
use ruca_workspace::{
    Project, Store,
    hook_inspection::source::{checkout::CheckoutObjects, refs},
};
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs,
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
pub(super) mod action;
pub(super) mod advance;
pub(super) mod view;
use unicode_normalization::UnicodeNormalization;
use view::View;

const LOCAL: Fault = (
    "git_switch_unsupported",
    "Use the local Git client for this checkout or target",
);
const BUSY: Fault = (
    "git_switch_busy",
    "The checkout, branch or Git metadata is busy",
);
const DIRTY: Fault = (
    "git_switch_dirty",
    "Commit, stash or clean the worktree before switching branches",
);
const CHECK: Fault = (
    "git_switch_unverified",
    "Inspect this worktree before retrying. Git could not verify all files and metadata after checkout",
);

// Git can store several spellings of a name that macOS or Windows map to one file.
/// Only ordinary non-ASCII letters, numbers and accents are admitted. Validate the portable
/// spelling too (e.g. a compatibility character must not turn into a slash or reserved name).
pub(super) fn portable_component(name: &str) -> Result<String, Fault> {
    if !crate::files::valid_edit_name(name)
        || name.chars().any(|c| {
            !c.is_ascii()
                && !c.is_alphanumeric()
                && !matches!(c, '\u{300}'..='\u{34e}'|'\u{350}'..='\u{36f}')
        })
    {
        return Err(LOCAL);
    }
    let folded: String = name
        .nfkc()
        .flat_map(char::to_uppercase)
        .flat_map(char::to_lowercase)
        .nfkc()
        .collect();
    if !crate::files::valid_edit_name(&folded) {
        return Err(LOCAL);
    }
    Ok(folded)
}
pub(super) fn valid_name(name: &str) -> bool {
    !matches!(name, "" | "HEAD" | "@")
        && !name.starts_with(['-', '.'])
        && !name.starts_with("refs/")
        && name.len() <= 1024
        && name.split('/').count() <= 30
        && !name.contains(char::is_whitespace)
        && name.split('/').all(crate::files::valid_edit_name)
        && git2::Reference::is_valid_name(&format!("refs/heads/{name}"))
}
pub(super) fn current(admin: &Dir) -> Result<String, Fault> {
    refs::ref_file(admin, "HEAD", 2048)
        .map_err(|_| DENIED)?
        .and_then(|s| {
            s.trim_end()
                .strip_prefix("ref: refs/heads/")
                .filter(|n| valid_name(n))
                .map(str::to_owned)
        })
        .ok_or(LOCAL)
}
pub(super) fn pointer(repo: &Repository, common: &Dir, name: &str) -> Result<Oid, Fault> {
    let refs = refs::Refs::open(repo.object_format(), common.try_clone().map_err(|_| BAD)?)
        .map_err(|_| DENIED)?;
    let value = refs.read(name).map_err(|_| DENIED)?.ok_or(INVALID)?;
    refs.oid(&value).ok_or(LOCAL)
}
fn free_in_other(admin: &Dir, own: &Handle, name: &str) -> Result<(), Fault> {
    if dir_id(admin)? == *own {
        return Ok(());
    }
    let selected = format!("ref: {name}");
    if refs::ref_file(admin, "HEAD", 2048)
        .map_err(|_| DENIED)?
        .is_none_or(|s| s.trim_end() == selected)
    {
        return Err(BUSY);
    }
    for sequencer in ["rebase-merge", "rebase-apply"] {
        if let Some(dir) = refs::subdir(admin, sequencer).map_err(|_| DENIED)?
            // A `git am` stays on its branch, which HEAD names, and holds no other.
            && refs::ref_file(&dir, "applying", 2048)
                .map_err(|_| DENIED)?
                .is_none()
            && refs::ref_file(&dir, "head-name", 2048)
                .map_err(|_| DENIED)?
                .is_none_or(|s| s.trim_end() == name)
        {
            return Err(BUSY);
        }
    }
    if refs::ref_file(admin, "BISECT_START", 2048)
        .map_err(|_| DENIED)?
        .is_some_and(|s| {
            s.trim_end().trim_start_matches("refs/heads/") == name.trim_start_matches("refs/heads/")
        })
    {
        return Err(BUSY);
    }
    Ok(())
}
pub(super) fn free(common: &Dir, pin: &Pinned, name: &str) -> Result<(), Fault> {
    free_in_other(common, &pin.admin, name)?;
    if let Some(worktrees) = refs::subdir(common, "worktrees").map_err(|_| DENIED)? {
        for (i, e) in worktrees.entries().map_err(|_| DENIED)?.enumerate() {
            if i >= 1024 {
                return Err(LOCAL);
            }
            let n = e
                .map_err(|_| DENIED)?
                .file_name()
                .into_string()
                .map_err(|_| DENIED)?;
            let admin = refs::subdir(&worktrees, &n)
                .map_err(|_| DENIED)?
                .ok_or(DENIED)?;
            free_in_other(&admin, &pin.admin, name)?;
        }
    }
    Ok(())
}
pub(super) fn guard(
    store: &Store,
    pin: &Pinned,
    project: &Project,
    generation: &str,
    protected: &[Handle],
) -> Result<(), Fault> {
    guard_paused(store, pin, project, generation, protected)?;
    let admin = pin.admin_dir()?;
    for file in [
        "MERGE_HEAD",
        "REVERT_HEAD",
        "CHERRY_PICK_HEAD",
        "REBASE_HEAD",
        "rebase-merge",
        "rebase-apply",
        "sequencer",
        "BISECT_LOG",
        "index.lock",
        "HEAD.lock",
    ] {
        match admin.symlink_metadata(file) {
            Ok(_) if !file.ends_with(".lock") => return Err(BUSY),
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(_) => return Err(DENIED),
        }
    }
    Ok(())
}
/// The same registration, credential and activity checks, for a checkout paused in an operation.
pub(super) fn guard_paused(
    store: &Store,
    pin: &Pinned,
    project: &Project,
    generation: &str,
    protected: &[Handle],
) -> Result<(), Fault> {
    if !store
        .repo_settings_grant_active(project, generation)
        .map_err(|_| DENIED)?
        || !pin.share.active(store)?.1.is_empty()
    {
        return Err(DENIED);
    }
    crate::files::check_root(&pin.share)?;
    let repo = pin.repository()?;
    let actual = ruca_workspace::canonical_path(repo.path()).map_err(|_| DENIED)?;
    let metadata = ruca_workspace::git_folder(&project.path);
    for entry in store.list().map_err(|_| DENIED)? {
        // A bare repository is its own data.
        if entry.path != project.path && entry.path.starts_with(&metadata) {
            return Err(DENIED);
        }
    }
    for parent in actual.ancestors() {
        if protected.contains(&identity(parent)?) {
            return Err(DENIED);
        }
    }
    if ruca_sessions::activity::checkout_busy(store.profile_dir(), &pin.share.session_cwd)
        .map_err(|_| BUSY)?
    {
        return Err(BUSY);
    }
    Ok(())
}

pub(super) fn run(
    mut cmd: Command,
    args: &[&str],
    detect_output: bool,
) -> Result<(bool, bool), Fault> {
    let mut capture = tempfile::tempfile().map_err(|_| BAD)?;
    let mut child = cmd
        .args(args)
        .stdout(if detect_output {
            Stdio::from(capture.try_clone().map_err(|_| BAD)?)
        } else {
            Stdio::null()
        })
        .spawn()
        .map_err(|_| LOCAL)?;
    let deadline = Instant::now() + Duration::from_secs(45);
    loop {
        if let Some(status) = child.try_wait().map_err(|_| BAD)? {
            let dirty = detect_output && capture.seek(SeekFrom::End(0)).map_err(|_| BAD)? > 0;
            return Ok((status.success(), dirty));
        }
        if Instant::now() >= deadline
            || (detect_output && capture.metadata().map_err(|_| BAD)?.len() > 256 * 1024)
        {
            let _ = child.kill();
            let _ = child.wait();
            return Err(LOCAL);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn copy_original(
    admin: &Dir,
    name: &str,
    mut out: impl Write,
    lock: &GitLock<'_>,
    limit: u64,
) -> Result<(), Fault> {
    let f = crate::files::single_regular(admin, name, false)?;
    let attr = f.metadata().map_err(|_| BAD)?;
    if attr.len() > limit {
        return Err(LOCAL);
    }
    lock.file
        .set_permissions(attr.permissions())
        .map_err(|_| BAD)?;
    if io::copy(&mut f.take(limit + 1), &mut out).map_err(|_| BAD)? != attr.len() {
        return Err(BUSY);
    }
    Ok(())
}
fn add_file(path: &Path, to: &mut GitLock<'_>, limit: u64) -> Result<(), Fault> {
    let f = fs::File::open(path).map_err(|_| CHECK)?;
    if !f.metadata().map_err(|_| CHECK)?.is_file()
        || io::copy(&mut f.take(limit + 1), &mut to.file).map_err(|_| CHECK)? > limit
    {
        return Err(CHECK);
    }
    to.file.sync_all().map_err(|_| CHECK)
}
/// The source branch and checkout locks, clean checks, private checkout
/// and reflog publication are shared by origin and local commit advances.
trait Update {
    fn old(&self) -> Oid;
    fn new_tip(&self) -> Oid;
    fn tracking_ref(&self) -> Option<String>;
    fn verify(&self, pin: &Pinned, repo: &Repository, common: &Dir) -> Result<(), Fault>;
    fn snapshot(
        &self,
        pin: &Pinned,
        repo: &Repository,
        profile: &Path,
    ) -> Result<CheckoutObjects, Fault>;
    fn publish_objects(&self, _repo: &Repository) -> Result<(), Fault> {
        Ok(())
    }
    fn reflog(&self) -> Result<String, Fault>;
}

impl BranchWrites {
    pub(crate) fn switch_branch(&self, store: &Store, params: &Value) -> Answer {
        let selector = params["worktree"].as_str().ok_or(INVALID)?;
        let target = &params["target"];
        if params.as_object().is_none_or(|o| o.len() != 2)
            || target.as_object().is_none_or(|o| o.len() != 2)
            || target["kind"] != "local"
        {
            return Err(INVALID);
        }
        let name = target["name"]
            .as_str()
            .filter(|s| valid_name(s))
            .ok_or(INVALID)?;
        self.transition(store, selector, name, None)
    }

    pub(crate) fn checkout(&self, store: &Store, params: Value) -> Answer {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Checkout {
            worktree: String,
            branch: String,
            #[serde(default)]
            detached: bool,
        }
        let p: Checkout = serde_json::from_value(params).map_err(|_| INVALID)?;
        if p.detached || !valid_name(&p.branch) {
            return Err(INVALID);
        }
        self.transition(store, &p.worktree, &p.branch, None)
    }

    fn transition(
        &self,
        store: &Store,
        selector: &str,
        name: &str,
        advance: Option<&dyn Update>,
    ) -> Answer {
        let (pin, project, epoch) = self.get(store, selector)?;
        pin.share.active(store)?;
        crate::files::check_root(&pin.share)?;
        let repo = pin.repository()?;
        let common = pin.common_dir()?;
        let admin = pin.admin_dir()?;
        let from = current(&admin)?;
        let dst = match advance {
            Some(plan) => plan.tracking_ref(),
            None => Some(format!("refs/heads/{name}")),
        };
        let src = format!("refs/heads/{from}");
        let new = match &dst {
            Some(target) => pointer(&repo, &common, target)?,
            None => advance.ok_or(INVALID)?.new_tip(),
        };
        let result = || json!({"ok":true,"branch":name,"head":new.to_string()});
        if let Some(plan) = advance {
            plan.verify(pin, &repo, &common)?;
            if from != name || new != plan.new_tip() {
                return Err(advance::CHANGED);
            }
            let old = pointer(&repo, &common, &src)?;
            if old == new {
                return Ok(
                    json!({"ok":true,"branch":name,"head":new.to_string(),"advanced":false}),
                );
            }
            if old != plan.old() {
                return Err(advance::CHANGED);
            }
        } else if from == name {
            return Ok(result());
        }
        let _activity =
            ruca_workspace::index::activity::try_exclusive(store.profile_dir(), &pin.share.path)
                .map_err(|_| BUSY)?;
        let check = || {
            guard(store, pin, project, epoch, &self.protected)?;
            if let Some(plan) = advance {
                plan.verify(pin, &pin.repository()?, &common)?;
            }
            Ok::<(), Fault>(())
        };
        check()?;
        let old = pointer(&repo, &common, &src)?;
        if advance.is_some_and(|plan| old != plan.old()) {
            return Err(advance::CHANGED);
        }
        // Also serialize Ruca switchers from distinct worktrees targeting the same branch.
        let mut ref_dirs = Vec::new();
        for full in std::iter::once(&src).chain(dst.as_ref()) {
            let (parent, leaf) = full.rsplit_once('/').ok_or(INVALID)?;
            let parts = parent.split('/').collect::<Vec<_>>();
            let dir = directory(&common, &parts, true, &self.protected)?;
            ref_dirs.push((dir, format!("{leaf}.lock")));
        }
        let mut tips = ref_dirs
            .iter()
            .map(|(d, n)| GitLock::acquire(d, n.clone(), BUSY))
            .collect::<Result<Vec<_>, _>>()?;
        let mut head = GitLock::acquire(&admin, "HEAD.lock".into(), BUSY)?;
        let mut index = GitLock::acquire(&admin, "index.lock".into(), BUSY)?;
        if advance.is_some() {
            writeln!(tips[0].file, "{new}").map_err(|_| BAD)?;
            tips[0].file.sync_all().map_err(|_| BAD)?;
        }
        let stable = || {
            if current(&admin)? != from
                || pointer(&repo, &common, &src)? != old
                || dst
                    .as_ref()
                    .map(|d| pointer(&repo, &common, d))
                    .transpose()?
                    .is_some_and(|tip| tip != new)
                || tips.iter().any(|l| !l.owns_name().unwrap_or(false))
            {
                return Err(BUSY);
            }
            for (full, (dir, _)) in std::iter::once(&src).chain(dst.as_ref()).zip(&ref_dirs) {
                let parts = full
                    .rsplit_once('/')
                    .ok_or(INVALID)?
                    .0
                    .split('/')
                    .collect::<Vec<_>>();
                if dir_id(dir)? != dir_id(&directory(&common, &parts, false, &self.protected)?)? {
                    return Err(BUSY);
                }
            }
            Ok(())
        };
        let reserved = if advance.is_some() {
            &src
        } else {
            dst.as_ref().ok_or(INVALID)?
        };
        free(&common, pin, reserved)?;
        stable()?;
        let objects = match advance {
            Some(plan) => plan.snapshot(pin, &repo, store.profile_dir())?,
            None => CheckoutObjects::open(pin.hook_source(&repo)?, store.profile_dir(), [old, new])
                .map_err(|_| LOCAL)?,
        };
        let scoped = crate::files::IndexFiles::open(store, &pin.share, &self.protected)?;
        let mut spellings = HashMap::new();
        for (relative, [was_tracked, will_be_tracked]) in &objects.paths {
            path(relative)?;
            // Check every component, including an absent parent and a file-to-directory transition.
            let mut key = String::new();
            let mut offset = 0;
            for part in relative.split('/') {
                if !key.is_empty() {
                    key.push('/');
                    offset += 1;
                }
                key.push_str(&portable_component(part)?);
                offset += part.len();
                let spelled = &relative[..offset];
                if spellings
                    .insert(key.clone(), spelled)
                    .is_some_and(|other| other != spelled)
                {
                    return Err(LOCAL);
                }
            }
            let existing = scoped.file(relative)?;
            if existing.is_some() && !was_tracked && *will_be_tracked {
                return Err(DIRTY);
            }
            if existing.is_some_and(|f| f.metadata().map_or(true, |m| m.len() > 32 * 1024 * 1024))
                || super::index_edit::custom_filter(&repo, Path::new(relative))?
            {
                return Err(LOCAL);
            }
        }
        // Native Git sees only two verified snapshots in a private Git directory.
        // The temporary branch never exists in the real repository. A fast-forward
        // publishes only the source branch tip, preserving the symbolic HEAD.
        let temporary = advance.map(|_| format!("ruca-forward-{}", uuid::Uuid::new_v4().simple()));
        let switch_name = temporary.as_deref().unwrap_or(name);
        let private_target = format!("refs/heads/{switch_name}");
        let view = View::open(pin, &repo, store, [(&src, old), (&private_target, new)])?;
        let copied = view.path().join("index");
        copy_original(
            &admin,
            "index",
            fs::File::create_new(&copied).map_err(|_| BAD)?,
            &index,
            64 * 1024 * 1024,
        )?;
        let saved = git2::Index::open_ext(&copied, repo.object_format()).map_err(|_| LOCAL)?;
        if saved.has_conflicts()
            || saved.iter().any(|e| {
                e.flags_extended != 0 || git2::IndexEntryFlag::from_bits_retain(e.flags).is_valid()
            })
        {
            return Err(LOCAL);
        }
        drop(saved);
        let git = || view.command(objects.path());
        if !run(
            git(),
            &[
                "diff",
                "--cached",
                "--quiet",
                "--no-ext-diff",
                "--no-textconv",
                "HEAD",
                "--",
            ],
            false,
        )?
        .0
        {
            return Err(DIRTY);
        }
        // Do not trust saved stat/assume-unchanged information for the clean guard.
        fs::remove_file(&copied).map_err(|_| BAD)?;
        if !run(git(), &["read-tree", "HEAD"], false)?.0 {
            return Err(LOCAL);
        }
        let (ok, dirty) = run(
            git(),
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=normal",
                "--ignore-submodules=none",
            ],
            true,
        )?;
        if !ok {
            return Err(LOCAL);
        }
        if dirty {
            return Err(DIRTY);
        }
        let record = logs_enabled(&repo)?;
        let logs = advance::log_dir(&admin, &["logs"], "HEAD", record, &self.protected)?;
        let mut log = logs
            .as_ref()
            .map(|d| advance::stage_log(d, "HEAD"))
            .transpose()?;
        let (parent, leaf) = src.rsplit_once('/').ok_or(INVALID)?;
        let branch_parts = std::iter::once("logs")
            .chain(parent.split('/'))
            .collect::<Vec<_>>();
        let branch_logs = if advance.is_some() {
            advance::log_dir(&common, &branch_parts, leaf, record, &self.protected)?
        } else {
            None
        };
        let mut branch_log = branch_logs
            .as_ref()
            .map(|d| advance::stage_log(d, leaf))
            .transpose()?;
        if let Some(plan) = advance {
            let line = plan.reflog()?;
            if let Some(entry) = &mut log {
                advance::append(entry, &line)?;
            }
            if let Some(entry) = &mut branch_log {
                advance::append(entry, &line)?;
            }
        } else {
            head.file
                .set_permissions(
                    admin
                        .symlink_metadata("HEAD")
                        .map_err(|_| DENIED)?
                        .permissions(),
                )
                .map_err(|_| BAD)?;
            writeln!(head.file, "ref: {}", dst.as_ref().ok_or(INVALID)?).map_err(|_| BAD)?;
            head.file.sync_all().map_err(|_| BAD)?;
        }
        let ready = || {
            stable()?;

            if !head.owns_name().unwrap_or(false)
                || !index.owns_name().unwrap_or(false)
                || branch_log
                    .as_ref()
                    .is_some_and(|l| !l.owns_name().unwrap_or(false))
                || log
                    .as_ref()
                    .is_some_and(|l| !l.owns_name().unwrap_or(false))
            {
                return Err(BUSY);
            }
            if let Some(d) = &branch_logs
                && dir_id(d)?
                    != dir_id(&directory(&common, &branch_parts, false, &self.protected)?)?
            {
                return Err(BUSY);
            }
            if let Some(logs) = &logs
                && dir_id(logs)? != dir_id(&directory(&admin, &["logs"], false, &self.protected)?)?
            {
                return Err(BUSY);
            }
            Ok(())
        };
        check()?;
        free(&common, pin, reserved)?;
        scoped.recheck(store)?;
        ready()?;
        if let Some(plan) = advance {
            plan.publish_objects(&repo)?;
            check()?;
            scoped.recheck(store)?;
            ready()?;
        }
        let completed = run(
            git(),
            &[
                "switch",
                "--no-guess",
                "--no-recurse-submodules",
                "--no-overwrite-ignore",
                "--",
                switch_name,
            ],
            false,
        );
        let landed = fs::read_to_string(view.path().join("HEAD")).map_err(|_| CHECK)?;
        if landed.trim_end() != format!("ref: {private_target}") {
            return Err(CHECK);
        }
        check().map_err(|_| CHECK)?;
        free(&common, pin, reserved).map_err(|_| CHECK)?;
        scoped.recheck(store).map_err(|_| CHECK)?;
        ready().map_err(|_| CHECK)?;
        add_file(&copied, &mut index, 64 * 1024 * 1024)?;
        if advance.is_none()
            && let Some(l) = log.as_mut()
        {
            add_file(&view.path().join("logs/HEAD"), l, 4096)?;
        }
        index.publish("index").map_err(|_| CHECK)?;
        if let Some(l) = log.as_mut() {
            l.publish("HEAD").map_err(|_| CHECK)?;
        }
        if let Some(l) = branch_log.as_mut() {
            l.publish(leaf).map_err(|_| CHECK)?;
        }
        if advance.is_some() {
            tips[0].publish(leaf).map_err(|_| CHECK)?;
        } else {
            head.publish("HEAD").map_err(|_| CHECK)?;
        }
        if current(&admin)? != name || pointer(&repo, &common, reserved)? != new {
            return Err(CHECK);
        }
        let mut response = result();
        if advance.is_some() {
            response["advanced"] = true.into();
        }
        let clean = run(
            git(),
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=normal",
                "--ignore-submodules=none",
            ],
            true,
        );
        if !matches!(completed, Ok((true, _))) || !matches!(clean, Ok((true, false))) {
            response["warning"]="Git moved HEAD. Inspect the working files because a clean checkout could not be confirmed.".into();
        }
        Ok(response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn portable_paths_detect_case_and_unicode_aliases() {
        for (a, b) in [("자료", "자료"), ("é", "e\u{301}"), ("Straße", "STRASSE")] {
            assert_eq!(
                portable_component(a).unwrap(),
                portable_component(b).unwrap()
            );
        }
        assert!(portable_component("ＦＯＯ／ＢＡＲ").is_err());
        assert!(portable_component("ＣＯＮ").is_err());
    }
}
