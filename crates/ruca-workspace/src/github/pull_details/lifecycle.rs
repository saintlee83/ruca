//! Whether the pull request on screen can be merged, and the changes to its state
//! other than the merge itself. Each change is checked, sent once and read back with
//! one repository URL and token.

use super::{Header, PullAction, Revision, access, invalid, repository, token};
use crate::accounts::Access;
use crate::github::{
    HttpFailure, MergeStrategy, STACK_AUTO_MERGE, check_no_stack,
    checks::merge_queue::{self, Pr},
    manage::{self, GraphFailure},
};
use serde_json::{Value, json};
use std::{io, path::Path, time::Duration};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    Draft,
    Open,
    Closed,
    Merged,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Close,
    Reopen,
    Ready,
    EnableAutoMerge(MergeStrategy),
    DisableAutoMerge,
    /// Into the merge queue of the base branch. With a method through auto-merge, which first waits
    /// for what is missing. The queue itself merges with its own method.
    MergeWhenReady(Option<MergeStrategy>),
    /// Out of the merge queue, while `entry` is its place there.
    LeaveQueue {
        entry: String,
    },
}

/// The pull request as the page shows it, which a change must still find on GitHub.
#[derive(Clone, PartialEq, Eq)]
pub struct Shown {
    pub revision: Revision,
    base: String,
    standing: Standing,
    access: Option<Access>,
}

impl Header {
    pub fn standing(&self) -> Standing {
        if self.merged() {
            Standing::Merged
        } else if self.item["state"] == "closed" {
            Standing::Closed
        } else if self.item["draft"] == true {
            Standing::Draft
        } else {
            Standing::Open
        }
    }

    pub fn shown(&self) -> Shown {
        Shown {
            revision: self.revision.clone(),
            base: self.item["base"]["ref"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            standing: self.standing(),
            access: self.access.clone(),
        }
    }

    fn auto_merge(&self) -> bool {
        self.item["auto_merge"].is_object()
    }
}

impl Change {
    /// `status` is only read for the changes of a merge queue, and only while it is open.
    fn done(&self, now: &Header, status: Option<&Status>) -> bool {
        let queued = status.is_some_and(|status| status.queued.is_some());
        let standing = now.standing();
        match self {
            Self::Close => standing == Standing::Closed,
            Self::Reopen => matches!(standing, Standing::Open | Standing::Draft),
            Self::Ready => standing == Standing::Open,
            Self::EnableAutoMerge(_) => now.auto_merge() || standing == Standing::Merged,
            Self::DisableAutoMerge => standing != Standing::Merged && !now.auto_merge(),
            Self::MergeWhenReady(_) => queued || now.auto_merge() || standing == Standing::Merged,
            Self::LeaveQueue { .. } => standing != Standing::Merged && !queued,
        }
    }

    fn queues(&self) -> bool {
        matches!(self, Self::MergeWhenReady(_) | Self::LeaveQueue { .. })
    }

    /// Whether the merge queue still is as the page showed it.
    fn still_offered(&self, status: Option<&Status>) -> bool {
        match self {
            Self::MergeWhenReady(_) => {
                status.is_some_and(|status| status.when_ready.as_ref() == Some(self))
            }
            Self::LeaveQueue { entry } => status
                .and_then(|status| status.queued.as_ref())
                .is_some_and(|queued| queued.entry == *entry),
            _ => true,
        }
    }

    fn send(&self, base: &str, now: &Header, token: Option<&str>) -> io::Result<()> {
        let queue = |op| {
            let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
            Pr {
                slug: repository(base)?,
                number: now.revision.number,
                id: &text(&now.item["node_id"]),
                head: &now.revision.head,
                branch: &text(&now.item["base"]["ref"]),
            }
            .send(base, token, op, &uuid::Uuid::new_v4().to_string())
            .map(drop)
            .map_err(|failure| failure.cause)
        };
        let change = match self {
            Self::Close | Self::Reopen => {
                let edit = PullAction::Edit {
                    number: now.revision.number,
                    title: None,
                    body: None,
                    open: Some(*self == Self::Reopen),
                };
                let item = edit.send(&format!("{base}/pulls"), token)?;
                let state = if *self == Self::Close {
                    "closed"
                } else {
                    "open"
                };
                return if item["state"] == state {
                    Ok(())
                } else {
                    Err(invalid("GitHub returned an unexpected answer."))
                };
            }
            Self::Ready => manage::Change::Draft(false),
            Self::EnableAutoMerge(method) | Self::MergeWhenReady(Some(method)) => {
                manage::Change::AutoMerge {
                    commit: &now.revision.head,
                    method: *method,
                }
            }
            Self::DisableAutoMerge => manage::Change::DisableAutoMerge,
            Self::MergeWhenReady(None) => return queue(merge_queue::Change::Enqueue),
            Self::LeaveQueue { entry } => return queue(merge_queue::Change::Dequeue { entry }),
        };
        send_graph(base, &now.item, change, token)
    }
}

/// Sends one GraphQL change of the pull request just read as `item`.
pub(super) fn send_graph(
    base: &str,
    item: &Value,
    change: manage::Change<'_>,
    token: Option<&str>,
) -> io::Result<()> {
    // `change_selected` hides why GitHub refused, so the first cause is kept here.
    let mut cause = None;
    let result = manage::change_selected(item, change, |query, variables| {
        manage::graph_operation(base, query, None, variables, token).map_err(|error| {
            let text = invalid(error.to_string());
            cause = Some(error);
            text
        })
    });
    result
        .map(drop)
        .map_err(|error| cause.take().unwrap_or(error))
}

/// GitHub's definite no, in words. None when the change may have happened anyway.
pub(super) fn refusal(error: &io::Error) -> Option<String> {
    let cause = error.get_ref()?;
    if let Some(HttpFailure(status, _)) = cause.downcast_ref()
        && (400..500).contains(status)
        && *status != 408
    {
        return Some(match status {
            401 | 403 | 404 => format!(
                "Check that the selected account may change this pull request and is within its API rate limit (HTTP {status})."
            ),
            _ => format!("It returned HTTP {status}."),
        });
    }
    match cause.downcast_ref::<GraphFailure>()? {
        GraphFailure::Rejected | GraphFailure::Schema => {
            Some("It does not allow this change now.".into())
        }
        failure => Some(format!("{failure}.")),
    }
}

impl Shown {
    /// Sends at most one change. An error says whether it can be tried again.
    pub fn change(&self, path: &Path, change: Change) -> io::Result<()> {
        let base = self.revision.address(path)?;
        let access = access(path)?;
        if self.access.as_ref() != Some(&access) {
            return Err(invalid(
                "The GitHub account changed after you opened this pull request, so nothing was sent. Review it and try again.",
            ));
        }
        self.change_at(&base, access.token.as_deref(), &change)
    }

    fn same(&self, now: &Header) -> bool {
        let now = now.shown();
        (now.revision.id, &now.revision.head, &now.base)
            == (self.revision.id, &self.revision.head, &self.base)
    }

    fn change_at(&self, base: &str, token: Option<&str>, change: &Change) -> io::Result<()> {
        if token.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Select a GitHub account, or set GH_TOKEN or GITHUB_TOKEN, to change pull requests.",
            ));
        }
        let read = || {
            let now = Header::read_at(base, self.revision.number, token)?;
            // Only GraphQL tells about a merge queue.
            let status = (change.queues() && now.standing() == Standing::Open)
                .then(|| now.revision.status_at(base, token, false))
                .transpose()?;
            io::Result::Ok((now, status))
        };
        let (now, status) = read().map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("Could not check the pull request, so nothing was sent. {error}"),
            )
        })?;
        if !self.same(&now)
            || now.standing() != self.standing
            || change.done(&now, status.as_ref())
            || !change.still_offered(status.as_ref())
        {
            return Err(invalid(
                "The pull request changed after you opened it, so nothing was sent. Review it as it is now.",
            ));
        }
        // GitHub's page has it for a stack, where it merges those below too. Its API refuses it.
        if matches!(
            change,
            Change::EnableAutoMerge(_) | Change::MergeWhenReady(_)
        ) {
            check_no_stack(&now.item, STACK_AUTO_MERGE)?;
        }
        if !now.item["node_id"].as_str().is_some_and(manage::node_id) {
            return Err(invalid(
                "GitHub did not identify the pull request, so nothing was sent.",
            ));
        }
        let Err(error) = change.send(base, &now, token) else {
            return Ok(());
        };
        // A refusal can hide the reason and a lost reply the change, so the pull request
        // itself is asked. The change is never sent again from here.
        let refused = refusal(&error);
        let (after, status) = match (read(), &refused) {
            (Ok(after), _) => after,
            (Err(_), Some(reason)) => {
                return Err(io::Error::other(format!(
                    "GitHub refused the change. {reason}"
                )));
            }
            (Err(_), None) => {
                return Err(io::Error::other(
                    "GitHub's reply was lost, so it is unknown whether the pull request was changed. Check it on GitHub before trying again.",
                ));
            }
        };
        if after.revision.id == self.revision.id && change.done(&after, status.as_ref()) {
            return Ok(());
        }
        if !self.same(&after) || after.standing() != self.standing {
            return Err(io::Error::other(
                "The pull request changed meanwhile and this change was not made. Review it as it is now.",
            ));
        }
        let Some(reason) = refused else {
            return Err(io::Error::other(
                "GitHub's reply was lost, but the pull request was not changed. You can try again.",
            ));
        };
        let reason = match (change, after.item["mergeable_state"].as_str()) {
            (Change::EnableAutoMerge(_), Some("clean" | "unstable" | "has_hooks")) => {
                "This pull request can already be merged. Use Merge instead of auto-merge.".into()
            }
            (Change::MergeWhenReady(None), _) => format!(
                "GitHub did not add it to the merge queue. {reason} Its required checks may not be finished, and this repository does not allow auto-merge, which would wait for them."
            ),
            (Change::Reopen, _) if reason.contains("422") => {
                "GitHub could not reopen it. Its branch may be deleted, or another pull request may be open for it.".into()
            }
            _ => format!("GitHub refused the change. {reason}"),
        };
        Err(io::Error::other(reason))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MergeState {
    /// GitHub has not finished computing it.
    Checking,
    Ready,
    ChecksFailed,
    ChecksPending,
    ReviewRequired,
    ChangesRequested,
    Conflicts,
    /// The base branch only takes pull requests through a merge queue.
    Queue,
    Behind,
    Blocked,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub state: MergeState,
    /// The account cannot write to this repository.
    pub denied: bool,
    pub auto_merge: bool,
    /// The methods the repository and the rules of the base branch allow, the repository's default
    /// first. None when GitHub did not tell.
    pub methods: Option<Vec<MergeStrategy>>,
    /// The methods auto-merge can be enabled with, the repository's default first.
    /// Empty when it cannot be enabled.
    pub auto_methods: Vec<MergeStrategy>,
    /// The change that hands it to the merge queue of its base branch, where that is possible.
    pub when_ready: Option<Change>,
    /// Its place in the merge queue.
    pub queued: Option<Queued>,
    /// Whether it conflicts, whatever else holds the merge back. None while GitHub computes it.
    pub conflicting: Option<bool>,
    /// The commit its base branch is at on GitHub.
    pub base_tip: Option<String>,
    pub draft: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Queued {
    pub entry: String,
    pub position: Option<u64>,
    /// GitHub's word, as in `AWAITING_CHECKS`.
    pub state: String,
}

const STATUS: &str = r#"query RucaMergeStatus($owner:String!,$repo:String!,$number:Int!){
  repository(owner:$owner,name:$repo){
    nameWithOwner viewerPermission viewerDefaultMergeMethod autoMergeAllowed
    mergeCommitAllowed squashMergeAllowed rebaseMergeAllowed
    pullRequest(number:$number){
      number headRefOid state isDraft mergeable mergeStateStatus reviewDecision
      autoMergeRequest{enabledAt} statusCheckRollup{state} isMergeQueueEnabled
      mergeQueueEntry{id position state}
      baseRef{target{oid} rules(first:50){nodes{type parameters{... on PullRequestParameters{allowedMergeMethods}}}}}
    }
  }
}"#;

impl Status {
    fn from_repository(repo: &Value) -> Self {
        let pull = &repo["pullRequest"];
        let rules = pull["baseRef"]["rules"]["nodes"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        let queue = pull["isMergeQueueEnabled"] == true
            || rules.iter().any(|rule| rule["type"] == "MERGE_QUEUE");
        let merge = pull["mergeStateStatus"].as_str();
        let conflicting = pull["mergeable"] == "CONFLICTING" || merge == Some("DIRTY");
        let draft = pull["isDraft"] == true;
        let state = if pull["reviewDecision"] == "REVIEW_REQUIRED" {
            MergeState::ReviewRequired
        } else if pull["reviewDecision"] == "CHANGES_REQUESTED" {
            MergeState::ChangesRequested
        } else if conflicting {
            MergeState::Conflicts
        } else if queue {
            MergeState::Queue
        } else if merge == Some("BEHIND") {
            MergeState::Behind
        } else if merge == Some("BLOCKED") {
            MergeState::Blocked
        } else if pull["mergeable"] == "MERGEABLE"
            || matches!(merge, Some("CLEAN" | "UNSTABLE" | "HAS_HOOKS"))
        {
            match pull["statusCheckRollup"]["state"].as_str() {
                Some("ERROR" | "FAILURE") => MergeState::ChecksFailed,
                Some("EXPECTED" | "PENDING") => MergeState::ChecksPending,
                _ => MergeState::Ready,
            }
        } else {
            MergeState::Checking
        };
        let denied = matches!(repo["viewerPermission"].as_str(), Some("READ" | "TRIAGE"));
        let auto_merge = pull["autoMergeRequest"].is_object();
        // GitHub refuses auto-merge while nothing holds the merge back. A conflict can
        // sit behind a missing review.
        let waits = matches!(
            state,
            MergeState::ReviewRequired
                | MergeState::ChangesRequested
                | MergeState::Behind
                | MergeState::Blocked
        ) && !conflicting
            && merge != Some("UNSTABLE")
            && !queue;
        let methods = methods(repo, rules);
        let auto_allowed = repo["autoMergeAllowed"] == true;
        let auto = waits && !denied && !auto_merge && auto_allowed;
        let text = |value: &Value| value.as_str().map(str::to_owned);
        let entry = &pull["mergeQueueEntry"];
        let queued = entry.is_object().then(|| Queued {
            entry: text(&entry["id"]).unwrap_or_default(),
            position: entry["position"].as_u64(),
            state: text(&entry["state"]).unwrap_or_default(),
        });
        // Without auto-merge nothing waits for a missing review, and GitHub refuses it before that.
        let when_ready = queue
            && !(denied || auto_merge || conflicting || draft || queued.is_some())
            && (auto_allowed || state == MergeState::Queue);
        let any = methods
            .as_ref()
            .and_then(|methods| methods.first().copied());
        let through = auto_allowed.then(|| any.unwrap_or(MergeStrategy::Merge));
        Self {
            when_ready: when_ready.then_some(Change::MergeWhenReady(through)),
            queued,
            conflicting: (conflicting || pull["mergeable"] != "UNKNOWN").then_some(conflicting),
            base_tip: text(&pull["baseRef"]["target"]["oid"]),
            draft,
            state,
            denied,
            auto_merge,
            auto_methods: methods.clone().filter(|_| auto).unwrap_or_default(),
            methods,
        }
    }
}

// shortcut: only rulesets are read, not an older branch protection that wants a linear history.
// Add requiresLinearHistory when someone meets one: GitHub refuses the merge commit then.
fn methods(repo: &Value, rules: &[Value]) -> Option<Vec<MergeStrategy>> {
    let mut methods = vec![];
    for (method, name, allowed) in [
        (MergeStrategy::Squash, "SQUASH", "squashMergeAllowed"),
        (MergeStrategy::Merge, "MERGE", "mergeCommitAllowed"),
        (MergeStrategy::Rebase, "REBASE", "rebaseMergeAllowed"),
    ] {
        let ruled_out = rules.iter().any(|rule| {
            name == "MERGE" && rule["type"] == "REQUIRED_LINEAR_HISTORY"
                || rule["parameters"]["allowedMergeMethods"]
                    .as_array()
                    .is_some_and(|methods| !methods.iter().any(|allowed| allowed == name))
        });
        if repo[allowed].as_bool()? && !ruled_out {
            let first = repo["viewerDefaultMergeMethod"] == name;
            methods.insert(if first { 0 } else { methods.len() }, method);
        }
    }
    Some(methods)
}

impl Revision {
    /// GitHub starts computing the merge state when it is first asked for, so an
    /// unfinished one is read a few more times.
    pub fn merge_status(&self, path: &Path, draft: bool) -> io::Result<Status> {
        let base = self.address(path)?;
        let token = token(path)?;
        self.merge_status_at(&base, token.as_deref(), draft, Duration::from_secs(2))
    }

    fn merge_status_at(
        &self,
        base: &str,
        token: Option<&str>,
        draft: bool,
        pause: Duration,
    ) -> io::Result<Status> {
        const READS: usize = 5;
        let mut reads = 0;
        loop {
            let status = self.status_at(base, token, draft)?;
            reads += 1;
            // In a merge queue GitHub merges it on top of others, and this place is read often.
            let known = status.queued.is_some()
                || status.state != MergeState::Checking && status.conflicting.is_some();
            if known || reads == READS {
                return Ok(status);
            }
            std::thread::sleep(pause);
        }
    }

    fn status_at(&self, base: &str, token: Option<&str>, draft: bool) -> io::Result<Status> {
        let (owner, repo) = repository(base)?
            .split_once('/')
            .ok_or_else(|| invalid("Expected a GitHub repository"))?;
        let data = manage::graph_operation(
            base,
            STATUS,
            Some("RucaMergeStatus"),
            json!({"owner":owner,"repo":repo,"number":self.number}),
            token,
        )?;
        let repo = &data["repository"];
        let pull = &repo["pullRequest"];
        let same = |value: &Value, expected: &str| {
            value
                .as_str()
                .is_some_and(|value| value.eq_ignore_ascii_case(expected))
        };
        if !same(&repo["nameWithOwner"], &self.repo)
            || pull["number"] != self.number
            || !same(&pull["headRefOid"], &self.head)
            || pull["state"] != "OPEN"
            || pull["isDraft"] != draft
        {
            return Err(invalid("The pull request changed."));
        }
        Ok(Status::from_repository(repo))
    }
}

#[cfg(test)]
mod tests;
