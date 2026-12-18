//! Resolve the local selection first. No client-specified URL, fork switch or
//! alternate account can redirect the selected project's credentials.
use super::{CheckGrants, DENIED, Fault, INVALID, Root, State, Store, Value, binding};
use ruca_remote::github_items::{
    Command::{self, *},
    Kind,
};
use ruca_workspace::github::{
    checks::details::{ItemRead, RuntimeBinding},
    lookup::field_options::FieldOptions,
    work_items::tasks::Kind as TaskKind,
};
use serde_json::json;

const FAILED: Fault = (
    "github_read_failed",
    "Could not verify the selected GitHub repository or item",
);
fn task(kind: Kind) -> TaskKind {
    match kind {
        Kind::Issue => TaskKind::Issue,
        Kind::Pr => TaskKind::PullRequest,
    }
}
fn identity(pin: &RuntimeBinding) -> Result<Value, Fault> {
    let (owner, repo) = pin.slug().split_once('/').ok_or(DENIED)?;
    Ok(json!({"owner":owner,"repo":repo,"host":pin.project_host()}))
}

impl CheckGrants {
    pub(crate) fn items(
        &self,
        store: &Store,
        method: &str,
        mut params: Value,
    ) -> Result<Value, Fault> {
        let grant = self.projects.select(store, &params)?;
        params.as_object_mut().ok_or(INVALID)?.remove("repo");
        let command: Command =
            serde_json::from_value(json!({(method):params})).map_err(|_| INVALID)?;
        let (pin, _, slots) = self.bindings.get(&grant.project.path).ok_or(DENIED)?;
        let _permit = slots
            .try_acquire()
            .map_err(|_| ("github_busy", "GitHub read limit reached"))?;
        let current = || binding(grant, store).is_ok_and(|now| now == *pin);
        if !current() {
            return Err(DENIED);
        }
        let read = |query| pin.work_item_read(query).map_err(|_| FAILED);
        let value = match command {
            Slug {} => identity(pin)?,
            Upstream {} => {
                let (State::Ready(Some(repo)), Root::Git(root)) =
                    (grant.active(store)?, &grant.root)
                else {
                    return Err(DENIED);
                };
                let upstream = crate::git_inspection::source_links::direct_upstream(
                    &repo,
                    &root.admin_dir()?,
                )?;
                if let Some(url) = upstream
                    && let Ok(target) = RuntimeBinding::pin(store, &grant.project, &url)
                    && !target.slug().eq_ignore_ascii_case(pin.slug())
                {
                    identity(&target)?
                } else {
                    read(ItemRead::Upstream)?
                }
            }
            Issues { query, page, limit } => read(ItemRead::List {
                kind: Some(TaskKind::Issue),
                search: &query,
                page,
                limit,
                count: false,
            })?,
            List {
                kind,
                query,
                page,
                limit,
            } => read(ItemRead::List {
                kind: kind.map(task),
                search: &query,
                page,
                limit,
                count: false,
            })?,
            Count { kind, query } => read(ItemRead::List {
                kind: kind.map(task),
                search: &query,
                page: 1,
                limit: 1,
                count: true,
            })?,
            Issue { number } => read(ItemRead::Item {
                number,
                kind: Some(TaskKind::Issue),
                details: true,
            })?,
            Show { number, kind } => read(ItemRead::Item {
                number,
                kind: kind.map(task),
                details: false,
            })?,
            Details { number, kind } => read(ItemRead::Item {
                number,
                kind: kind.map(task),
                details: true,
            })?,
            BySlug {
                number,
                kind,
                owner,
                owner_repo,
                host,
            } => {
                if !format!("{owner}/{owner_repo}").eq_ignore_ascii_case(pin.slug())
                    || host.as_deref().is_some_and(|h| !pin.matches_host(h))
                {
                    return Err(DENIED);
                }
                read(ItemRead::Item {
                    number,
                    kind: Some(task(kind)),
                    details: false,
                })?
            }
            Branch { branch } => read(ItemRead::Branch { branch: &branch })?,
            Comments {
                pr_number,
                page,
                review,
            } => read(ItemRead::Comments {
                number: pr_number,
                page,
                review,
            })?,
            File {
                pr_number,
                path,
                head_sha,
                original,
                offset,
            } => read(ItemRead::File {
                number: pr_number,
                path: &path,
                sha: &head_sha,
                original,
                offset,
            })?,
            Quota {} => read(ItemRead::Rate)?,
            Labels {} => pin
                .field_options(FieldOptions::Labels, current)
                .map_err(|_| FAILED)?,
            Assignees {} => pin
                .field_options(FieldOptions::Assignees(&[]), current)
                .map_err(|_| FAILED)?,
        };
        if !current() {
            return Err(DENIED);
        }
        if serde_json::to_vec(&value).map_err(|_| FAILED)?.len() > 3 * 1024 * 1024 {
            return Err(("github_page_too_large", "Select a smaller GitHub page"));
        }
        Ok(value)
    }
}
