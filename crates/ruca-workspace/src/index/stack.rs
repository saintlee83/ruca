pub mod batch;
use super::{hosted, remote::lines};
use crate::{github, gitlab::GitLab, invalid};
use serde::Serialize;
use std::{collections::BTreeSet, io, path::Path};

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Pair {
    pub provider: &'static str,
    pub repository: String,
    pub base: String,
    pub head: String,
    pub base_oid: String,
    pub head_oid: String,
    pub commits_ahead: u32,
    pub commits_behind: u32,
    pub branches_published: bool,
}
fn branch(path: &Path, name: &str) -> io::Result<(String, bool)> {
    if name.is_empty() || name.len() > 1024 || name.starts_with('-') {
        return Err(invalid("Invalid local branch name"));
    }
    let local = format!("refs/heads/{name}");
    lines(path, &["check-ref-format", &local])?;
    let oid = lines(
        path,
        &["rev-parse", "--verify", &format!("{local}^{{commit}}")],
    )?;
    let published = lines(
        path,
        &[
            "rev-parse",
            "--verify",
            &format!("refs/remotes/origin/{name}^{{commit}}"),
        ],
    )
    .is_ok_and(|r| r == oid);
    Ok((oid, published))
}
pub fn plan(path: &Path, base: &str, branches: &[String]) -> io::Result<Vec<Pair>> {
    if branches.is_empty() || branches.len() > 32 {
        return Err(invalid("Choose one to 32 branch names in stack order"));
    }
    let remote = lines(path, &["remote", "get-url", "origin"])?;
    let (provider, repository) = hosted::parse(&remote)
        .filter(|(host, _)| matches!(*host, "github.com" | "gitlab.com"))
        .ok_or_else(|| invalid("Select a GitHub.com or GitLab.com origin"))?;
    let mut seen = BTreeSet::from([base]);
    let mut parent = base;
    let (mut base_oid, mut parent_published) = branch(path, parent)?;
    let mut pairs = Vec::new();
    for head in branches {
        if !seen.insert(head) {
            return Err(invalid("A review stack cannot repeat a branch"));
        }
        let (head_oid, published) = branch(path, head)?;
        let range = format!("{base_oid}...{head_oid}");
        let counts = lines(path, &["rev-list", "--left-right", "--count", &range])?;
        let mut counts = counts.split_ascii_whitespace().map(str::parse::<u32>);
        let mut count = || {
            counts
                .next()
                .and_then(Result::ok)
                .ok_or_else(|| invalid("Unexpected Git branch counts"))
        };
        pairs.push(Pair {
            provider,
            repository: repository.clone(),
            base: parent.to_owned(),
            head: head.clone(),
            base_oid,
            head_oid: head_oid.clone(),
            commits_behind: count()?,
            commits_ahead: count()?,
            branches_published: published && parent_published,
        });
        parent = head;
        base_oid = head_oid;
        parent_published = published;
    }
    Ok(pairs)
}
pub fn create(
    path: &Path,
    pair: &Pair,
    title: &str,
    body: &str,
    draft: bool,
) -> io::Result<serde_json::Value> {
    if !pair.branches_published || pair.commits_ahead == 0 {
        return Err(invalid(
            "Fetch origin and publish both branches with at least one commit to review",
        ));
    }
    if pair.provider == "github.com" {
        github::pull_action(
            path,
            github::PullAction::Create {
                head: &pair.head,
                head_repo: None,
                base: &pair.base,
                title,
                body,
                draft,
            },
        )
    } else {
        GitLab::for_worktree(path)?.create_merge_request(&pair.head, &pair.base, title, body, draft)
    }
}
