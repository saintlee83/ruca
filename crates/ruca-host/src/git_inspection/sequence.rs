//! Complete one owner-reviewed, already resolved operation. Never run a checkout,
//! sequencer script, editor, hook or signer on a paired client's behalf.
//! Aborts and rebase steps need Git itself and are in `recover`.
mod markers;
mod recover;
mod resolved;
use self::markers::Markers;
pub(super) use self::markers::finished;
pub(super) use self::recover::run_identity;
use super::{Answer, BAD, DENIED, Fault, INVALID, Pinned, commit, oid};
use anyhow::{Result, ensure};
use git2::{Commit, Oid, Repository, Signature, Tree};
use ruca_workspace::Store;
use same_file::Handle;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const CHANGED: Fault = (
    "git_sequence_changed",
    "The selected operation, message, index or resolved files changed. Review the checkout again.",
);
const LOCAL: Fault = (
    "git_sequence_local_required",
    "Use local Git for this operation, deletion, unrelated staged change or unresolved file.",
);
pub(super) const RECOVERY: Fault = (
    "git_sequence_recovery_required",
    "The branch was updated. Inspect HEAD and the remaining operation files locally before retrying.",
);

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Merge,
    CherryPick,
    Revert,
}

pub(super) struct Request<'a> {
    branch: &'a str,
    head: &'a str,
    kind: Kind,
    source: &'a str,
}

pub(super) struct Approval {
    kind: Kind,
    source: Oid,
    message: String,
    markers: Markers,
    pub(super) tree: Oid,
    files: resolved::Files,
}

pub(crate) struct Grants(Vec<commit::Entry>, Vec<recover::Entry>);

impl Grants {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty() && self.1.is_empty()
    }

    pub(crate) fn open(
        store: &Store,
        args: &[String],
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        ensure!(
            args.len().is_multiple_of(5) && args.len() <= 80,
            "Approve one recovery per worktree, up to sixteen worktrees"
        );
        let mut entries: Vec<commit::Entry> = Vec::new();
        let mut recoveries: Vec<recover::Entry> = Vec::new();
        for v in args.chunks_exact(5) {
            let share = crate::shares::Shares::open(store, &[PathBuf::from(&v[0])])?
                .0
                .pop()
                .ok_or_else(|| anyhow::anyhow!("Select an active Git worktree"))?;
            ensure!(
                !entries
                    .iter()
                    .map(|e| &e.pin)
                    .chain(recoveries.iter().map(|e| &e.pin))
                    .any(|pin| pin.share.id == share.id),
                "Choose distinct Git worktrees for recovery"
            );
            if let Some(action) = recover::Action::parse(&v[3]) {
                recoveries.push(recover::Entry::open(
                    store,
                    share,
                    credentials,
                    action,
                    &v[1..],
                )?);
                continue;
            }
            let kind = match v[3].as_str() {
                "complete-merge" => Kind::Merge,
                "continue-cherry-pick" => Kind::CherryPick,
                "continue-revert" => Kind::Revert,
                _ => {
                    anyhow::bail!(
                        "Choose complete-merge, or continue- or abort- with cherry-pick, revert or rebase, or abort-merge"
                    )
                }
            };
            let request = Request {
                branch: &v[1],
                head: &v[2],
                kind,
                source: &v[4],
            };
            entries.push(commit::Entry::open(
                store,
                share,
                credentials,
                Some(request),
            )?);
        }
        Ok(Self(entries, recoveries))
    }

    pub(crate) fn apply(&self, store: &Store, method: &str, p: &Value) -> Answer {
        let fields = p.as_object().ok_or(INVALID)?;
        let selector = p["worktree"].as_str().ok_or(INVALID)?;
        if let Some(answer) = recover::apply(&self.1, store, method, p) {
            return answer;
        }
        let kind = match method {
            "git.completeMerge" if fields.len() == 1 => Kind::Merge,
            "git.sequencerContinue" if fields.len() == 2 => match p["operation"].as_str() {
                Some("cherry-pick") => Kind::CherryPick,
                Some("revert") => Kind::Revert,
                _ => return Err(INVALID),
            },
            _ => return Err(INVALID),
        };
        let entry = self
            .0
            .iter()
            .find(|e| e.pin.share.matches(selector))
            .ok_or(DENIED)?;
        let approved = entry
            .sequence
            .as_ref()
            .filter(|s| s.kind == kind)
            .ok_or(DENIED)?;
        match entry.commit(store, &approved.message) {
            Ok(()) if kind == Kind::Merge => Ok(json!({"success":true})),
            Ok(()) => Ok(json!({"ok":true})),
            Err(fault) if fault == DENIED || kind != Kind::Merge => Err(fault),
            Err((_, reason)) => Ok(json!({"success":false,"error":reason})),
        }
    }
}

impl Request<'_> {
    pub(super) fn capture(
        self,
        store: &Store,
        pin: &Pinned,
        protected: &[Handle],
        branch: &str,
        parent: Option<Oid>,
    ) -> Result<Approval, Fault> {
        let repo = pin.repository()?;
        let admin = pin.admin_dir()?;
        let head = oid(&repo, self.head)?;
        let source = oid(&repo, self.source)?;
        if parent != Some(head) || head.is_zero() || source.is_zero() || self.branch != branch {
            return Err(CHANGED);
        }
        if repo.is_shallow() || !cfg!(any(windows, target_os = "linux", target_os = "macos")) {
            return Err(LOCAL);
        }
        let markers = Markers::read(self.kind, &repo, &admin)?;
        let message = markers.message(&repo, source)?;
        let mut index = commit::resolved_index(&repo, &admin)?;
        let tree = index.write_tree_to(&repo).map_err(|_| LOCAL)?;
        let paths = resolved::paths(&repo, self.kind, head, source, tree)?;
        let files = resolved::inspect(store, pin, protected, &repo, &index, &paths)?;
        Ok(Approval {
            kind: self.kind,
            source,
            message,
            markers,
            tree,
            files,
        })
    }
}

impl Approval {
    pub(super) fn verify(
        &self,
        store: &Store,
        pin: &Pinned,
        protected: &[Handle],
        hold: &markers::Hold<'_>,
    ) -> Result<(), Fault> {
        let repo = pin.repository()?;
        let admin = pin.admin_dir()?;
        let mut index = commit::resolved_index(&repo, &admin)?;
        if repo.is_shallow() || index.write_tree_to(&repo).map_err(|_| LOCAL)? != self.tree {
            return Err(CHANGED);
        }
        if resolved::inspect(store, pin, protected, &repo, &index, self.files.keys())? != self.files
        {
            return Err(CHANGED);
        }
        self.verify_markers(&repo, &admin, hold)
    }

    pub(super) fn reflog_action(&self) -> &'static str {
        match self.kind {
            Kind::Merge => "commit (merge)",
            Kind::CherryPick => "cherry-pick",
            Kind::Revert => "revert",
        }
    }

    pub(super) fn write_commit(
        &self,
        repo: &Repository,
        head: &Commit<'_>,
        tree: &Tree<'_>,
        signer: &Signature<'_>,
    ) -> Result<Oid, Fault> {
        let source = repo.find_commit(self.source).map_err(|_| CHANGED)?;
        let mut parents = vec![head];
        if self.kind == Kind::Merge {
            parents.push(&source);
        }
        let original = source.author();
        let author = if self.kind == Kind::CherryPick {
            for value in [original.name(), original.email()] {
                let value = value.map_err(|_| LOCAL)?;
                if value.trim() != value
                    || value.is_empty()
                    || value.len() > 1024
                    || value.contains(['<', '>'])
                    || value.chars().any(char::is_control)
                {
                    return Err(LOCAL);
                }
            }
            &original
        } else {
            signer
        };
        repo.commit(None, author, signer, &self.message, tree, &parents)
            .map_err(|_| BAD)
    }
}
