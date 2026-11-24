use super::{Layer, Pair, Review, positive};
use crate::{github, gitlab, invalid};
use serde_json::Value;
use std::{io, path::Path};
pub(super) enum Forge {
    Github(github::ReviewStackApi),
    Gitlab(gitlab::ReviewStackApi),
}
impl Forge {
    pub(super) fn new(path: &Path, pair: &Pair) -> io::Result<Self> {
        if pair.provider == "github.com" {
            github::ReviewStackApi::new(path, &pair.repository).map(Self::Github)
        } else {
            gitlab::ReviewStackApi::new(path, &pair.repository).map(Self::Gitlab)
        }
    }
    pub(super) fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Github(a), Self::Github(b)) => a.same(b),
            (Self::Gitlab(a), Self::Gitlab(b)) => a.same(b),
            _ => false,
        }
    }
    pub(super) fn authenticated(&self) -> bool {
        match self {
            Self::Github(a) => a.authenticated(),
            Self::Gitlab(a) => a.authenticated(),
        }
    }
    pub(super) fn project_id(&self, slug: &str) -> io::Result<u64> {
        let (v, key) = match self {
            Self::Github(a) => (a.json(&[], &[], None)?, "full_name"),
            Self::Gitlab(a) => (a.get(&[], &[])?, "path_with_namespace"),
        };
        if !v[key]
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case(slug))
        {
            return Err(invalid("The provider returned a different repository"));
        }
        positive(&v["id"])
    }
    pub(super) fn check_tip(&self, name: &str, oid: &str) -> io::Result<()> {
        let (v, key) = match self {
            Self::Github(a) => (a.json(&["branches", name], &[], None)?, "sha"),
            Self::Gitlab(a) => (a.get(&["repository", "branches", name], &[])?, "id"),
        };
        if v["name"] != name || v["commit"][key] != oid {
            return Err(invalid(
                "A provider branch tip differs from the local published plan",
            ));
        }
        Ok(())
    }
    pub(super) fn lookup(
        &self,
        pair: &Pair,
        project_id: u64,
        parent: bool,
    ) -> io::Result<Option<Review>> {
        let rows = self.list(pair, parent)?;
        match rows.as_array().map(Vec::as_slice) {
            Some([]) => Ok(None),
            Some([v]) => self.review(v, pair, project_id, parent).map(Some),
            _ => Err(invalid(
                "Ambiguous or invalid open review list; inspect the branch before retrying",
            )),
        }
    }
    pub(super) fn list(&self, pair: &Pair, parent: bool) -> io::Result<Value> {
        let head = if parent { &pair.base } else { &pair.head };
        match self {
            Self::Github(a) => {
                let owner = pair.repository.split('/').next().unwrap();
                a.json(
                    &["pulls"],
                    &[
                        ("head", &format!("{owner}:{head}")),
                        ("state", "open"),
                        ("per_page", "2"),
                    ],
                    None,
                )
            }
            Self::Gitlab(a) => a.get(
                &["merge_requests"],
                &[
                    ("source_branch", head),
                    ("state", "opened"),
                    ("scope", "all"),
                    ("per_page", "2"),
                ],
            ),
        }
    }
    pub(super) fn review(&self, v: &Value, p: &Pair, id: u64, parent: bool) -> io::Result<Review> {
        let (head, tip) = if parent {
            (&p.base, &p.base_oid)
        } else {
            (&p.head, &p.head_oid)
        };
        let (number, key, segment, valid) = match self {
            Self::Github(_) => (
                &v["number"],
                "html_url",
                "pull",
                v["state"] == "open"
                    && v["head"]["ref"] == *head
                    && v["head"]["sha"] == *tip
                    && v["head"]["repo"]["id"] == id
                    && v["base"]["repo"]["id"] == id
                    && (parent || (v["base"]["ref"] == p.base && v["base"]["sha"] == p.base_oid)),
            ),
            Self::Gitlab(_) => (
                &v["iid"],
                "web_url",
                "-/merge_requests",
                v["state"] == "opened"
                    && v["source_branch"] == *head
                    && v["sha"] == *tip
                    && v["source_project_id"] == id
                    && v["target_project_id"] == id
                    && v["project_id"] == id
                    && (parent || v["target_branch"] == p.base),
            ),
        };
        let number = positive(number)?;
        let web = match self {
            Self::Github(a) => a.web(),
            Self::Gitlab(a) => a.web(),
        };
        let url = format!("{web}/{}/{segment}/{number}", p.repository);
        if !valid
            || !v[key]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(&url))
        {
            return Err(invalid(
                "The review belongs to a different repository, branch, tip or base, or is no longer open",
            ));
        }
        Ok(Review { number, url })
    }
    pub(super) fn create(&self, pair: &Pair, l: &Layer) -> io::Result<Value> {
        match self {
            Self::Github(a) => a.create(github::PullAction::Create {
                head: &pair.head,
                base: &pair.base,
                title: &l.title,
                body: &l.body,
                draft: l.draft,
            }),
            Self::Gitlab(a) => a
                .api
                .create_merge_request(&pair.head, &pair.base, &l.title, &l.body, l.draft),
        }
    }
}
