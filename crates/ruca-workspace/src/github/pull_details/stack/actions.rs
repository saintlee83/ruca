//! A stack merge includes the open pull requests below the chosen one. Review
//! those exact revisions before asking GitHub to merge or enqueue them.
use super::*;
use crate::accounts::Access;
use crate::github::{access, needed, read_json, request};
use reqwest::Method;
use std::{
    path::PathBuf,
    process::{Command, Stdio},
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    MergeThrough,
    AttachAbove(u64),
    RebaseLocal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layer {
    pub number: u64,
    pub title: String,
    pub head: String,
    pub base: String,
    pub commit: String,
    base_commit: String,
    id: u64,
    draft: bool,
}

#[derive(Clone)]
pub struct Plan {
    revision: Revision,
    account: Access,
    path: PathBuf,
    change: Change,
    stack: Option<u64>,
    layers: Vec<Layer>,
    program: Option<PathBuf>,
}

fn changed() -> io::Error {
    invalid("The stack or a pull request changed. Refresh and review the current branches.")
}

fn field(v: &Value) -> io::Result<String> {
    v.as_str()
        .filter(|s| !s.is_empty() && s.len() <= 1024 && !s.chars().any(char::is_control))
        .map(str::to_owned)
        .ok_or_else(changed)
}

impl Layer {
    fn read(v: &Value) -> io::Result<Self> {
        let head = &v["head"];
        let base = &v["base"];
        let commit = |v: &Value| {
            field(v).and_then(|s| {
                if crate::github::checks::valid_check_head(&s) {
                    Ok(s.to_ascii_lowercase())
                } else {
                    Err(changed())
                }
            })
        };
        if v["state"] != "open"
            || v["merged_at"].is_string()
            || v["merged"] == true
            || head["repo"]["id"].as_u64().is_none_or(|n| n == 0)
            || head["repo"]["id"] != base["repo"]["id"]
        {
            return Err(invalid(
                "Choose open pull requests from the same repository.",
            ));
        }
        Ok(Self {
            number: v["number"]
                .as_u64()
                .filter(|n| *n > 0)
                .ok_or_else(changed)?,
            id: v["id"].as_u64().filter(|n| *n > 0).ok_or_else(changed)?,
            head: field(&head["ref"])?,
            base: field(&base["ref"])?,
            title: field(&v["title"])?,
            commit: commit(&head["sha"])?,
            base_commit: commit(&base["sha"])?,
            draft: v["draft"].as_bool().ok_or_else(changed)?,
        })
    }
}

fn api(
    base: &str,
    token: &str,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> io::Result<Value> {
    read_json(request(
        method,
        base,
        path,
        "application/vnd.github+json",
        body,
        Some(token),
    )?)
}

fn stack_entries(stack: &Value, number: u64) -> io::Result<&[Value]> {
    if stack["number"] != number || stack["open"] != true {
        return Err(changed());
    }
    stack["pull_requests"]
        .as_array()
        .map(Vec::as_slice)
        .filter(|a| !a.is_empty() && a.len() <= 100)
        .ok_or_else(changed)
}

fn chain(layers: &[Layer]) -> io::Result<()> {
    let mut numbers = HashSet::new();
    let mut branches = HashSet::new();
    branches.insert(&layers.first().ok_or_else(changed)?.base);
    for item in layers {
        if !numbers.insert(item.number) || !branches.insert(&item.head) {
            return Err(changed());
        }
    }
    if layers
        .windows(2)
        .any(|w| w[0].head != w[1].base || w[0].commit != w[1].base_commit)
    {
        return Err(invalid(
            "These pull requests do not form a chain. Check the target of each branch.",
        ));
    }
    Ok(())
}

fn inspect(
    base: &str,
    token: &str,
    revision: &Revision,
    change: Change,
) -> io::Result<(Option<u64>, Vec<Layer>)> {
    let read = |n| Header::read_at(base, n, Some(token));
    let current = read(revision.number)?;
    if current.revision != *revision {
        return Err(changed());
    }
    let own = Layer::read(&current.item)?;
    let repo = &current.item["base"]["repo"]["id"];
    if let Change::AttachAbove(n) = change {
        if current.stacked() || n == 0 || n == own.number {
            return Err(changed());
        }
        let parent = read(n)?;
        let above = Layer::read(&parent.item)?;
        if parent.item["base"]["repo"]["id"] != *repo {
            return Err(changed());
        }
        let id = if parent.stacked() {
            let place = parent.place().ok_or_else(changed)?;
            if place.size != place.position {
                return Err(invalid("Select the top pull request of the parent stack."));
            }
            Some(place.stack)
        } else {
            None
        };
        let layers = vec![above, own];
        chain(&layers)?;
        return Ok((id, layers));
    }
    let place = current.place().ok_or_else(changed)?;
    let stack = api(
        base,
        token,
        Method::GET,
        &format!("/stacks/{}", place.stack),
        None,
    )?;
    let entries = stack_entries(&stack, place.stack)?;
    if entries.len() as u64 != place.size
        || entries.iter().any(|e| e["base"]["repo"]["id"] != *repo)
        || stack["base"]["ref"] != place.base
    {
        return Err(changed());
    }
    let through = if change == Change::MergeThrough {
        place.position as usize
    } else {
        entries.len()
    };
    // Some responses retain an already merged prefix. GitHub retargets the first
    // surviving branch to the trunk. Never include the merged work in the approval.
    let start = entries
        .iter()
        .take_while(|item| item["state"] == "closed" && item["merged_at"].is_string())
        .count();
    if start >= place.position as usize || start >= through {
        return Err(changed());
    }
    let layers = entries[start..through]
        .iter()
        .map(Layer::read)
        .collect::<io::Result<Vec<_>>>()?;
    if layers[place.position as usize - start - 1] != own || layers[0].base != place.base {
        return Err(changed());
    }
    if change == Change::MergeThrough && layers.iter().any(|row| row.draft) {
        return Err(invalid(
            "Mark every pull request being merged as ready for review first.",
        ));
    }
    chain(&layers)?;
    Ok((Some(place.stack), layers))
}

impl Plan {
    pub fn prepare(
        path: &Path,
        revision: Revision,
        account: Access,
        change: Change,
    ) -> io::Result<Self> {
        let base = revision.address(path)?;
        if access(path)? != account {
            return Err(changed());
        }
        let token = account
            .token
            .as_deref()
            .ok_or_else(|| needed("manage pull request stacks"))?;
        let (stack, layers) = inspect(&base, token, &revision, change)?;
        let mut plan = Self {
            path: path.to_owned(),
            revision,
            account,
            change,
            stack,
            layers,
            program: None,
        };
        if change == Change::RebaseLocal {
            let (program, _) = plan.local()?;
            plan.program = Some(program);
        }
        Ok(plan)
    }
    pub fn layers(&self) -> &[Layer] {
        &self.layers
    }
    pub fn change(&self) -> Change {
        self.change
    }
    pub fn revision(&self) -> &Revision {
        &self.revision
    }
    pub fn workspace(&self) -> &Path {
        &self.path
    }

    /// Writes at most once. A lost answer is never a reason to repeat a write.
    pub fn confirm(self) -> io::Result<String> {
        let base = self.revision.address(&self.path)?;
        if access(&self.path)? != self.account {
            return Err(changed());
        }
        let token = self
            .account
            .token
            .as_deref()
            .ok_or_else(|| needed("manage pull request stacks"))?;
        let (stack, layers) = inspect(&base, token, &self.revision, self.change)?;
        if stack != self.stack || layers != self.layers {
            return Err(changed());
        }
        match self.change {
            Change::MergeThrough => merge(&base, token, &self.revision),
            Change::AttachAbove(parent) => {
                attach(&base, token, self.stack, parent, self.revision.number)
            }
            Change::RebaseLocal => {
                let store = crate::Store::open_default()?;
                let _held = crate::index::activity::begin_in(store.profile_dir(), &self.path)?;
                let (program, mut command) = self.local()?;
                if self.program.as_ref() != Some(&program) {
                    return Err(changed());
                }
                let result = command
                    .args(["stack", "rebase"])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()?;
                if result.success() {
                    Ok("Rebased the local stack. Review its branches before pushing.".into())
                } else {
                    Err(io::Error::other(
                        "The local rebase stopped. Check git status and resolve conflicts before gh stack rebase --continue, or use gh stack rebase --abort.",
                    ))
                }
            }
        }
    }

    fn local(&self) -> io::Result<(PathBuf, Command)> {
        let path = &self.path;
        let clean = crate::git::git(path)
            .args(["status", "--porcelain"])
            .output()?;
        if !clean.status.success() || !clean.stdout.is_empty() {
            return Err(invalid(
                "Commit or stash your changes before rebasing a stack.",
            ));
        }
        let (program, search) = crate::accounts::gh_sign_in::stack_program(&self.account)?;
        let command = || crate::accounts::gh_sign_in::stack_command(&program, &search, path);
        let result = crate::git::output_within(
            command().args(["stack", "view", "--json"]),
            Duration::from_secs(30),
        )?;
        if !result.status.success() {
            return Err(invalid(
                "Install GitHub's gh-stack extension and check out a local branch of this stack first.",
            ));
        }
        let value: Value = serde_json::from_slice(&result.stdout)?;
        self.same_local(&value)?;
        // gh-stack keeps metadata in Git's common directory. A direct git commit may
        // have changed a branch without refreshing that metadata.
        for row in &self.layers {
            let reference = format!("refs/heads/{}", row.head);
            let result = crate::git::output_within(
                crate::git::git(path).args(["show-ref", "--verify", "--hash", "--", &reference]),
                Duration::from_secs(10),
            )?;
            if !result.status.success()
                || String::from_utf8_lossy(&result.stdout).trim() != row.commit
            {
                return Err(invalid(
                    "A local branch has changed since it was submitted. Check the stack again.",
                ));
            }
        }
        Ok((program.clone(), command()))
    }

    fn same_local(&self, value: &Value) -> io::Result<()> {
        let layers = value["branches"].as_array().ok_or_else(changed)?;
        let start = layers
            .iter()
            .take_while(|item| {
                item["isMerged"] == true && item["isCurrent"] == false && item["isQueued"] == false
            })
            .count();
        let layers = &layers[start..];
        if value["trunk"] != self.layers[0].base || layers.len() != self.layers.len() {
            return Err(changed());
        }
        for (layer, row) in layers.iter().zip(&self.layers) {
            let url = format!(
                "https://github.com/{}/pull/{}",
                self.revision.repo, row.number
            );
            if layer["name"] != row.head
                || layer["isCurrent"] != (row.number == self.revision.number)
                || layer["pr"]["state"] != "OPEN"
                || layer["pr"]["number"] != row.number
                || !layer["pr"]["url"]
                    .as_str()
                    .is_some_and(|u| u.eq_ignore_ascii_case(&url))
                || layer["head"] != row.commit
                || layer["isMerged"] != false
                || layer["isQueued"] != false
            {
                return Err(invalid(
                    "Local branches differ from the stack on GitHub. Review them with gh stack view.",
                ));
            }
        }
        if !self
            .layers
            .iter()
            .any(|row| value["currentBranch"] == row.head && row.number == self.revision.number)
        {
            return Err(invalid(
                "Check out the branch of this pull request before rebasing.",
            ));
        }
        Ok(())
    }
}

fn attach(
    base: &str,
    token: &str,
    stack: Option<u64>,
    parent: u64,
    child: u64,
) -> io::Result<String> {
    let (path, ids) = match stack {
        Some(n) => (format!("/stacks/{n}/add"), vec![child]),
        None => ("/stacks".into(), vec![parent, child]),
    };
    let result = api(
        base,
        token,
        Method::POST,
        &path,
        Some(json!({"pull_requests":ids})),
    )?;
    let n = result["number"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or_else(changed)?;
    let entries = stack_entries(&result, n)?;
    if stack.is_some_and(|prior| prior != n)
        || entries.len() < 2
        || entries[entries.len() - 2]["number"] != parent
        || entries.last().unwrap()["number"] != child
    {
        return Err(invalid(
            "GitHub did not confirm the order. Check the stack before trying again.",
        ));
    }
    Ok(format!("Added PR #{child} above #{parent} in stack #{n}."))
}

fn merge(base: &str, token: &str, revision: &Revision) -> io::Result<String> {
    let n = revision.number;
    let path = format!("/pulls/{n}/merge-async");
    let mut result = api(
        base,
        token,
        Method::PUT,
        &path,
        Some(json!({"sha":revision.head,"merge_action":"default"})),
    )?;
    let mut request_id = None;
    for poll in 0..=16 {
        match result["status"].as_str() {
            Some("merged") => return Ok(format!("GitHub merged the stack through #{n}.")),
            Some("enqueued") => {
                return Ok(format!(
                    "GitHub queued the stack through #{n}. It has not merged yet."
                ));
            }
            Some("failed") => {
                return Err(invalid(
                    "GitHub could not merge the stack. Review its rules, checks and branch order.",
                ));
            }
            Some("pending") => {
                let details = &result["details"];
                let uuid = details["uuid"]
                    .as_str()
                    .and_then(|id| uuid::Uuid::parse_str(id).ok())
                    .ok_or_else(changed)?;
                if details["expected_head_sha"]
                    .as_str()
                    .is_some_and(|sha| sha != revision.head)
                    || request_id.replace(uuid).is_some_and(|old| old != uuid)
                {
                    return Err(changed());
                }
                if poll == 16 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(400));
                result = api(base, token, Method::GET, &format!("{path}/{uuid}"), None)?;
            }
            _ => {
                return Err(invalid(
                    "GitHub did not confirm the result. Check the stack before trying again.",
                ));
            }
        }
    }
    Ok(format!(
        "GitHub is still processing the merge through #{n}. Refresh the pull requests to check the result."
    ))
}

#[cfg(test)]
mod tests;
