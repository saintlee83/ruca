//! Apply exactly one reviewed cherry-pick or revert to its original branch.
mod candidate;
use self::candidate::Candidate;
use super::{
    BAD, BUSY, BranchWrites, CHECK, DENIED, Dir, Fault, INVALID, Oid, Pinned, Repository, Store,
    Update, current, guard, pointer, valid_name,
};
use crate::git_inspection::{
    Answer,
    commit::policy::{Git, Policy},
    oid,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};

const CHANGED: Fault = (
    "git_action_changed",
    "Check the selected branch, commit and original checkout again",
);
const LOCAL: Fault = (
    "git_action_local_required",
    "Use local Git for this repository policy, merge driver or commit",
);
const CONFLICT: Fault = (
    "git_action_conflict",
    "The selected change conflicts with this branch. Resolve it locally.",
);

pub(crate) struct Grant {
    writes: BranchWrites,
    branch: String,
    old: Oid,
    commit: Oid,
    revert: bool,
    git: Git,
    policy: Policy,
    state: Mutex<State>,
}
#[derive(Default)]
enum State {
    #[default]
    Waiting,
    Preview(Box<Candidate>),
    Applied {
        approval: uuid::Uuid,
        head: Oid,
        receipt: Value,
    },
    Unverified,
}

impl Grant {
    pub(crate) fn open(
        store: &Store,
        args: &[String],
        credentials: &[Option<&Path>],
    ) -> Result<Option<Self>> {
        if args.is_empty() {
            return Ok(None);
        }
        ensure!(
            args.len() == 5,
            "Approve only one cherry-pick or revert per host"
        );
        let selector = &args[0];
        let writes = BranchWrites::open(store, &[PathBuf::from(selector)], credentials)?;
        let (pin, _, _) = writes
            .get(store, selector)
            .map_err(|_| anyhow::anyhow!("Select an active Git worktree by its absolute path"))?;
        let branch = &args[1];
        let revert = match args[3].as_str() {
            "cherry-pick" => false,
            "revert" => true,
            _ => anyhow::bail!("Select cherry-pick or revert"),
        };
        ensure!(
            valid_name(branch) && branch.is_ascii() && !branch.eq_ignore_ascii_case("HEAD"),
            "Choose an ordinary local branch"
        );
        let capture = || -> Result<_, Fault> {
            let repo = pin.repository()?;
            let common = pin.common_dir()?;
            let old = oid(&repo, &args[2])?;
            let commit = oid(&repo, &args[4])?;
            if old.is_zero()
                || commit.is_zero()
                || current(&pin.admin_dir()?)? != *branch
                || pointer(&repo, &common, &format!("refs/heads/{branch}"))? != old
                || repo.find_commit(commit).map_err(|_| LOCAL)?.parent_count() != 1
            {
                return Err(CHANGED);
            }
            let git = Git::open(pin)?;
            let policy = git.policy(pin, &common)?;
            Ok((old, commit, git, policy))
        };
        let (old, commit, git, policy) = capture()
            .map_err(|(_, why)| anyhow::anyhow!("{why}"))
            .context(
                "Check branch, HEAD, full single-parent commit ID and unsigned local commit policy",
            )?;
        Ok(Some(Self {
            writes,
            branch: branch.to_owned(),
            old,
            commit,
            revert,
            git,
            policy,
            state: Mutex::default(),
        }))
    }
    fn operation(&self) -> &'static str {
        if self.revert { "revert" } else { "cherry-pick" }
    }
    fn verify(&self, pin: &Pinned, repo: &Repository, common: &Dir) -> Result<(), Fault> {
        if repo.is_shallow()
            || repo.state() != git2::RepositoryState::Clean
            || current(&pin.admin_dir()?)? != self.branch
            || self.git.policy(pin, common)? != self.policy
        {
            return Err(CHANGED);
        }
        if let Some(info) = ruca_workspace::hook_inspection::source::refs::subdir(common, "info")
            .map_err(|_| DENIED)?
            && !matches!(info.symlink_metadata("attributes"),Err(e) if e.kind()==std::io::ErrorKind::NotFound)
        {
            return Err(LOCAL);
        }
        Ok(())
    }

    pub(crate) fn call(&self, store: &Store, method: &str, p: Value) -> Answer {
        let fields = p.as_object().filter(|p| p.len() == 3).ok_or(INVALID)?;
        let get = |name: &str| fields.get(name).and_then(Value::as_str).ok_or(INVALID);
        let selector = get("worktree")?;
        let preview = method == "ruca.git.commitActionPreview";
        let operation = match method {
            "ruca.git.commitActionPreview" => get("operation")?,
            "git.cherryPick" => "cherry-pick",
            "git.revert" => "revert",
            _ => return Err(INVALID),
        };
        if operation != self.operation() || get("commitId")? != self.commit.to_string() {
            return Err(DENIED);
        }
        let mut state = self.state.try_lock().map_err(|_| BUSY)?;
        let (pin, project, registration) = self.writes.get(store, selector)?;
        let _hold = store
            .hold_repo_settings_grant(project, registration)
            .map_err(|_| DENIED)?
            .ok_or(DENIED)?;
        pin.share.active(store)?;
        let repo = pin.repository()?;
        let common = pin.common_dir()?;
        self.verify(pin, &repo, &common)?;
        let head = pointer(&repo, &common, &format!("refs/heads/{}", self.branch))?;
        match &*state {
            State::Unverified => return Err(CHECK),
            State::Applied {
                approval,
                head: tip,
                receipt,
            } => {
                if !preview && get("approval")? != approval.to_string() {
                    return Err(DENIED);
                }
                if *tip != head {
                    return Err(CHANGED);
                }
                let mut answer = receipt.clone();
                answer["replayed"] = true.into();
                return Ok(answer);
            }
            State::Waiting if !preview => return Err(DENIED),
            State::Preview(candidate)
                if !preview && get("approval")? != candidate.approval.to_string() =>
            {
                return Err(DENIED);
            }
            _ => {}
        }
        if head != self.old {
            return Err(CHANGED);
        }
        guard(store, pin, project, registration, &self.writes.protected)?;
        if matches!(*state, State::Waiting) {
            let candidate = self.build(store.profile_dir(), pin, &repo)?;
            self.verify(pin, &pin.repository()?, &common)?;
            if pointer(&repo, &common, &format!("refs/heads/{}", self.branch))? != head {
                return Err(CHANGED);
            }
            *state = State::Preview(Box::new(candidate));
        }
        let State::Preview(candidate) = &*state else {
            return Err(DENIED);
        };
        if preview {
            return Ok(candidate.preview.clone());
        }
        let result =
            self.writes
                .transition(store, selector, &self.branch, Some(&Apply(self, candidate)));
        let mut reply = match result {
            Ok(reply) => reply,
            Err(e) => {
                if e == CHECK {
                    *state = State::Unverified;
                }
                return Err(e);
            }
        };
        reply["operation"] = self.operation().into();
        reply["commitId"] = self.commit.to_string().into();
        reply["applied"] = true.into();
        reply["replayed"] = false.into();
        reply["success"] = json!(true);
        // Drop the private object directory as soon as the approved tip is
        // installed. Replays need only the bound result, never its objects.
        *state = State::Applied {
            approval: candidate.approval,
            head: candidate.id,
            receipt: reply.clone(),
        };
        Ok(reply)
    }
}

struct Apply<'a>(&'a Grant, &'a Candidate);
impl Update for Apply<'_> {
    fn old(&self) -> Oid {
        self.0.old
    }
    fn new_tip(&self) -> Oid {
        self.1.id
    }
    fn tracking_ref(&self) -> Option<String> {
        None
    }
    fn verify(&self, pin: &Pinned, repo: &Repository, common: &Dir) -> Result<(), Fault> {
        self.0.verify(pin, repo, common)
    }
    fn snapshot(
        &self,
        pin: &Pinned,
        repo: &Repository,
        profile: &Path,
    ) -> Result<super::CheckoutObjects, Fault> {
        self.1.checkout(pin, repo, profile, self.0.old)
    }
    fn publish_objects(&self, repo: &Repository) -> Result<(), Fault> {
        self.1.publish(repo)?;
        let child = repo.find_commit(self.1.id).map_err(|_| BAD)?;
        if child.parent_count() != 1 || child.parent_id(0).map_err(|_| BAD)? != self.0.old {
            return Err(CHANGED);
        }
        Ok(())
    }
    fn reflog(&self) -> Result<String, Fault> {
        Ok(self.1.log.clone())
    }
}
