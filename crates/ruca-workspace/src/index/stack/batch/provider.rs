use super::{Layer, Pair, Review, positive};
use crate::{github, gitlab, invalid};
use serde_json::Value;
use std::{io, path::Path};
/// The forge's immutable identifier for a repository, independent of its mutable name.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum RepoId {
    Numeric(u64),
    Uuid(uuid::Uuid),
}
impl RepoId {
    pub(super) fn number(self) -> io::Result<u64> {
        if let Self::Numeric(n) = self {
            Ok(n)
        } else {
            Err(invalid("Expected a numeric forge repository ID"))
        }
    }
    pub(super) fn guid(v: &Value) -> io::Result<Self> {
        v.as_str()
            .and_then(|s| uuid::Uuid::parse_str(s).ok())
            .filter(|id| !id.is_nil())
            .map(Self::Uuid)
            .ok_or_else(|| invalid("Missing forge repository UUID"))
    }
}
impl PartialEq<RepoId> for Value {
    fn eq(&self, id: &RepoId) -> bool {
        match id {
            RepoId::Numeric(n) => self.as_u64() == Some(*n),
            RepoId::Uuid(_) => RepoId::guid(self).ok().as_ref() == Some(id),
        }
    }
}
pub(super) enum Forge {
    Bitbucket(super::bitbucket::Api),
    Azure(super::azure::Api),
    Gitea(super::gitea::Api),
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
            (Self::Bitbucket(a), Self::Bitbucket(b)) => a.same(b),
            (Self::Azure(a), Self::Azure(b)) => a.same(b),
            (Self::Gitea(a), Self::Gitea(b)) => a.same(b),
            (Self::Gitlab(a), Self::Gitlab(b)) => a.same(b),
            _ => false,
        }
    }
    pub(super) fn authenticated(&self) -> bool {
        match self {
            Self::Github(a) => a.authenticated(),
            Self::Bitbucket(a) => a.authenticated(),
            Self::Azure(a) => a.authenticated(),
            Self::Gitea(a) => a.authenticated(),
            Self::Gitlab(a) => a.authenticated(),
        }
    }
    pub(super) fn project_id(&self, slug: &str) -> io::Result<RepoId> {
        let (v, key) = match self {
            Self::Bitbucket(a) => return a.project().map(|m| m.0),
            Self::Azure(a) => return a.project().map(|m| m.0),
            Self::Gitea(a) => return a.project().map(|m| m.0),
            Self::Github(a) => (a.json(&[], &[], None)?, "full_name"),
            Self::Gitlab(a) => (a.get(&[], &[])?, "path_with_namespace"),
        };
        if !v[key]
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case(slug))
        {
            return Err(invalid("The provider returned a different repository"));
        }
        positive(&v["id"]).map(RepoId::Numeric)
    }
    pub(super) fn check_tip(&self, name: &str, oid: &str) -> io::Result<()> {
        let (v, key) = match self {
            Self::Bitbucket(a) => return a.check_tip(name, oid),
            Self::Azure(a) => return a.check_tip(name, oid),
            Self::Gitea(a) => return a.check_tip(name, oid),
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
        project_id: RepoId,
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
            Self::Bitbucket(a) => a.list(head, true, 2),
            Self::Azure(a) => a.list(head, true, 2),
            Self::Gitea(a) => a.list(head, true, 2),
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
    pub(super) fn review(
        &self,
        v: &Value,
        p: &Pair,
        id: RepoId,
        parent: bool,
    ) -> io::Result<Review> {
        let (head, tip) = if parent {
            (&p.base, &p.base_oid)
        } else {
            (&p.head, &p.head_oid)
        };
        let (number, key, segment, valid) = match self {
            Self::Bitbucket(a) => return a.receipt(v, p, id),
            Self::Azure(a) => return a.receipt(v, p, id),
            Self::Gitea(a) => return a.receipt(v, p, id),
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
            Self::Bitbucket(_) => unreachable!("Bitbucket receipt projected above"),
            Self::Azure(_) => unreachable!("Azure receipt projected above"),
            Self::Gitea(_) => unreachable!("Gitea receipt projected above"),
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
            Self::Bitbucket(a) => a.create(pair, l),
            Self::Azure(a) => a.create(pair, l),
            Self::Gitea(a) => a.create(pair, l),
            Self::Github(a) => a.create(github::PullAction::Create {
                head: &pair.head,
                head_repo: None,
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
