//! Read GitHub work items through a host-selected project and account.
use serde_json::Value;
#[derive(clap::Args)]
pub struct Request {
    /// Approved checkout path, project ID, or slug:HOST/OWNER/REPO for details.
    #[arg(long, allow_hyphen_values = true)]
    pub repo: String,
    #[command(subcommand)]
    pub command: Command,
}
#[derive(Clone, Copy, clap::ValueEnum, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Issue,
    Pr,
}

fn page() -> u32 {
    1
}
fn limit() -> u16 {
    25
}
crate::rpc_commands::rpc_commands! {
    /// Identify the origin owner, repository and host.
    Slug => "github.repoSlug" {}
    /// Resolve the direct upstream or the origin's parent fork.
    Upstream => "github.repoUpstream" {}
    /// List open issues or search with task filters.
    Issues => "github.listIssues" {
        #[arg(long,default_value_t=page())] #[serde(default="page")] page:u32,
        #[arg(long,default_value_t=limit())] #[serde(default="limit")] limit:u16,
        #[arg(long,default_value="")] #[serde(default)] query:String,
    }
    /// Read an issue without treating a PR number as an issue.
    Issue => "github.issue" {number:u64}
    /// Search the approved origin. Pages and counts are independent per type.
    List => "github.listWorkItems" {
        #[arg(long)] #[serde(rename="type")] kind:Option<Kind>,
        #[arg(long,default_value_t=page())] #[serde(default="page")] page:u32,
        #[arg(long,default_value_t=limit())] #[serde(default="limit")] limit:u16,
        #[arg(long,default_value="")] #[serde(default)] query:String,
    }
    /// Count matching issues or PRs.
    Count => "github.countWorkItems" {
        #[arg(long)] #[serde(rename="type")] kind:Option<Kind>,
        #[arg(long,default_value="")] #[serde(default)] query:String,
    }
    /// Show a compact work item card.
    Show => "github.workItem" {number:u64,#[arg(long)] #[serde(rename="type")] kind:Option<Kind>}
    /// Read an item's body, labels, assignees and PR head/base revisions.
    Details => "github.workItemDetails" {number:u64,#[arg(long)] #[serde(rename="type")] kind:Option<Kind>}
    /// Read a card only if the selected host and slug still match.
    BySlug => "github.workItemByOwnerRepo" {
        number:u64,#[arg(long)] #[serde(rename="type")] kind:Kind,
        #[arg(long)] owner:String,#[arg(long)] owner_repo:String,#[arg(long)] host:Option<String>,
    }
    /// Find an open PR for a branch in this repository, falling back to its newest closed PR.
    Branch => "github.prForBranch" {branch:String}
    /// Read the discussion or inline review comments of a pull request.
    Comments => "github.prComments" {
        pr_number:u64,#[arg(long)] #[serde(default)] review:bool,
        #[arg(long,default_value_t=page())] #[serde(default="page")] page:u32,
    }
    /// Read one side of a changed PR file pinned to the requested head commit.
    File => "github.prFileContents" {
        pr_number:u64,path:String,#[arg(long)] head_sha:String,
        #[arg(long)] #[serde(default)] original:bool,
        #[arg(long,default_value_t=0)] #[serde(default)] offset:usize,
    }
    /// List repository labels.
    Labels => "github.listLabels" {}
    /// List assignable users.
    Assignees => "github.listAssignableUsers" {}
    /// Show the selected account's core, search and GraphQL quotas.
    Quota => "github.rateLimit" {}
}
impl Request {
    pub(crate) fn capability(&self) -> &'static str {
        match self.command {
            Command::File { .. } => "ruca.github.files.v1",
            Command::Quota {} => "ruca.github.quota.v1",
            Command::Labels {} | Command::Assignees {} => "ruca.github.fields.v1",
            _ => "ruca.github.items.v1",
        }
    }
    pub(crate) fn into_rpc(self) -> (&'static str, Option<Value>) {
        let (mut method, mut p) = self.command.rpc();
        if let Some(params) = p.as_mut() {
            method = select_repo(self.repo, method, params);
        }
        (method, p)
    }
}

/// Only methods with an explicit slug contract use a slug selector. Unknown
/// selectors still go through ordinary registered-project matching.
pub(crate) fn select_repo(selector: String, method: &'static str, p: &mut Value) -> &'static str {
    let by_slug = match method {
        "github.workItemDetails" => Some("github.project.workItemDetailsBySlug"),
        "github.addIssueComment" => Some("github.project.addIssueCommentBySlug"),
        "github.updateIssue" => Some("github.project.updateIssueBySlug"),
        "github.updatePR" | "github.updatePRTitle" | "github.updatePRState" => {
            Some("github.project.updatePullRequestBySlug")
        }
        "ruca.github.editComment" => Some("github.project.updateIssueCommentBySlug"),
        "ruca.github.deleteComment" => Some("github.project.deleteIssueCommentBySlug"),
        _ => None,
    };
    if let (Some(method), Some(parts)) = (by_slug, selector.strip_prefix("slug:"))
        && let Some((host, rest)) = parts.split_once('/')
        && let Some((owner, repo)) = rest.split_once('/')
    {
        p["host"] = host.into();
        p["owner"] = owner.into();
        p["repo"] = repo.into();
        return method;
    }
    p["repo"] = selector.into();
    method
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_slug_selector_uses_project_contracts_without_redirecting_other_operations() {
        for (method, alias) in [
            (
                "github.workItemDetails",
                "github.project.workItemDetailsBySlug",
            ),
            (
                "github.updatePRTitle",
                "github.project.updatePullRequestBySlug",
            ),
            (
                "ruca.github.deleteComment",
                "github.project.deleteIssueCommentBySlug",
            ),
        ] {
            let mut p = serde_json::json!({"number":4});
            assert_eq!(
                select_repo("slug:git.example:8443/owner/project".into(), method, &mut p),
                alias
            );
            assert_eq!(
                p,
                serde_json::json!({"host":"git.example:8443","owner":"owner","repo":"project","number":4})
            );
        }
        let mut p = serde_json::json!({});
        assert_eq!(
            select_repo("path:/checkout".into(), "github.updateIssue", &mut p),
            "github.updateIssue"
        );
        assert_eq!(p, serde_json::json!({"repo":"path:/checkout"}));
    }
}
