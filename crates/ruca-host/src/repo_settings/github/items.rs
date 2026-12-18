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
    pub(super) fn resolve_slug(&self, store: &Store, params: &mut Value) -> Result<(), Fault> {
        if !self.enabled() {
            return Err(DENIED);
        }
        let values = params.as_object_mut().ok_or(INVALID)?;
        let part = |key: &str| {
            values
                .get(key)
                .and_then(Value::as_str)
                .filter(|s| {
                    !s.is_empty()
                        && s.len() <= 100
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
                })
                .ok_or(INVALID)
        };
        let slug = format!("{}/{}", part("owner")?, part("repo")?);
        let host = match values.get("host") {
            None => "github.com",
            Some(value) => value
                .as_str()
                .filter(|h| !h.is_empty() && h.len() <= 256)
                .ok_or(INVALID)?,
        };
        let mut selected = self.projects.0.iter().filter(|g| {
            self.bindings
                .get(&g.project.path)
                .is_some_and(|(pin, _, _)| {
                    pin.slug().eq_ignore_ascii_case(&slug)
                        && pin.matches_host(host)
                        && binding(g, store).is_ok_and(|current| current == *pin)
                })
        });
        let grant = selected.next().ok_or(DENIED)?;
        if selected.next().is_some() {
            return Err(DENIED);
        }
        let id = grant.project.runtime_id();
        values.remove("host");
        values.remove("owner");
        values.insert("repo".into(), id.into());
        Ok(())
    }

    pub(crate) fn items(
        &self,
        store: &Store,
        method: &str,
        mut params: Value,
    ) -> Result<Value, Fault> {
        let method = if method == "github.project.workItemDetailsBySlug" {
            self.resolve_slug(store, &mut params)?;
            "github.workItemDetails"
        } else {
            method
        };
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_slug_selects_one_registered_project_and_rejects_ambiguous_origins() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let store = Store::new(tmp.path().join("profile"));
        let add = |name: &str| -> anyhow::Result<_> {
            let path = tmp.path().join(name);
            let git = git2::Repository::init(&path)?;
            git.remote("origin", "https://github.com/owner/project.git")?;
            Ok(store.add(&path)?)
        };
        let first = add("one")?;
        let second = add("two")?;
        let one = CheckGrants::open(&store, std::slice::from_ref(&first.path), &[])?;
        let selection = || json!({"owner":"OWNER","repo":"project","host":"github.com","number":4});
        let mut value = selection();
        one.resolve_slug(&store, &mut value).unwrap();
        assert_eq!(value, json!({"repo":first.runtime_id(),"number":4}));
        let mut wrong = selection();
        wrong["host"] = "enterprise.example.invalid".into();
        assert_eq!(one.resolve_slug(&store, &mut wrong), Err(DENIED));
        let both = CheckGrants::open(&store, &[first.path.clone(), second.path.clone()], &[])?;
        assert_eq!(both.resolve_slug(&store, &mut selection()), Err(DENIED));
        store.remove(&first.path)?;
        store.add(&first.path)?;
        assert_eq!(one.resolve_slug(&store, &mut selection()), Err(DENIED));
        Ok(())
    }
}
