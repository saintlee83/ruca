use super::{
    PullAction,
    instance::{PUBLIC, Selection, Target},
    request,
};
use crate::{api::read_json, invalid};
use reqwest::{Method, Url};
use serde_json::Value;
use std::{io, path::Path};

pub(crate) struct ReviewStackApi(Selection);

impl ReviewStackApi {
    pub(crate) fn pinned(
        store: &crate::Store,
        project: &crate::Project,
        origin: &str,
    ) -> io::Result<Self> {
        Selection::pinned(store, project, origin).map(Self)
    }
    pub(super) fn of(repository: &super::push_create::Repository) -> io::Result<Self> {
        let slug = repository.name()?.to_owned();
        Ok(Self(Selection::public(
            repository.url.clone(),
            slug,
            repository.token.clone(),
        )))
    }
    pub(crate) fn web(&self) -> &str {
        &self.0.target.web
    }
    pub(crate) fn slug(&self) -> &str {
        &self.0.target.slug
    }
    pub(crate) fn new(path: &Path, slug: &str) -> io::Result<Self> {
        let selection = Target::selection(path)?;
        if selection.target.web != PUBLIC || !selection.target.slug.eq_ignore_ascii_case(slug) {
            return Err(invalid(
                "Review stacks require the selected GitHub.com origin",
            ));
        }
        Ok(Self(selection))
    }

    pub(crate) fn same_named_account(&self, other: &Self) -> bool {
        self.0.same_named_account(&other.0)
    }
    pub(crate) fn same(&self, other: &Self) -> bool {
        self.0 == other.0
    }
    pub(crate) fn authenticated(&self) -> bool {
        self.0.token.is_some()
    }
    pub(crate) fn json(
        &self,
        segments: &[&str],
        query: &[(&str, &str)],
        payload: Option<Value>,
    ) -> io::Result<Value> {
        let root = &self.0.target.base;
        let mut url = Url::parse(root).map_err(io::Error::other)?;
        url.path_segments_mut()
            .unwrap()
            .extend(segments.iter().copied());
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query.iter().copied());
        }
        let response = request(
            if payload.is_some() {
                Method::POST
            } else {
                Method::GET
            },
            root,
            &url.as_str()[root.len()..],
            "application/vnd.github+json",
            payload,
            self.0.token.as_deref(),
        )?;
        read_json(response)
    }
    /// These are read-only review fields on this repository. Older Enterprise schemas may omit them.
    pub(crate) fn review_policy(
        &self,
        number: u64,
        source_id: u64,
        target_id: u64,
        head: &str,
    ) -> io::Result<Option<Value>> {
        if !self.authenticated() || number > i32::MAX as u64 {
            return Ok(None);
        }
        let (owner, name) = self
            .slug()
            .split_once('/')
            .ok_or_else(|| invalid("Invalid review repository"))?;
        let query = "query RucaHostedReviewPolicy($owner:String!,$name:String!,$number:Int!){repository(owner:$owner,name:$name){databaseId autoMergeAllowed pullRequest(number:$number){number headRefOid headRepository{databaseId} baseRepository{databaseId} reviewDecision mergeStateStatus autoMergeRequest{enabledAt}}}}";
        // The REST PR and check rollup remain independently verifiable for older GHES or scoped tokens.
        let Some(data) = super::manage::graph_operation(
            &self.0.target.base,
            query,
            Some("RucaHostedReviewPolicy"),
            serde_json::json!({"owner":owner,"name":name,"number":number}),
            self.0.token.as_deref(),
        )
        .ok() else {
            return Ok(None);
        };
        let repo = &data["repository"];
        let pr = &repo["pullRequest"];
        if repo["databaseId"] != target_id
            || pr["number"] != number
            || pr["headRepository"]["databaseId"] != source_id
            || pr["baseRepository"]["databaseId"] != target_id
            || pr["headRefOid"] != head
        {
            return Err(invalid(
                "Hosted review policy belongs to another repository or revision",
            ));
        }
        let mut fields = serde_json::Map::new();
        if let Some(v) = pr.get("reviewDecision").filter(|v| {
            v.is_null()
                || matches!(
                    v.as_str(),
                    Some("APPROVED" | "CHANGES_REQUESTED" | "REVIEW_REQUIRED")
                )
        }) {
            fields.insert("reviewDecision".into(), v.clone());
        }
        if let Some(s) = pr["mergeStateStatus"].as_str().filter(|s| {
            matches!(
                *s,
                "BEHIND"
                    | "BLOCKED"
                    | "CLEAN"
                    | "DIRTY"
                    | "DRAFT"
                    | "HAS_HOOKS"
                    | "UNKNOWN"
                    | "UNSTABLE"
            )
        }) {
            fields.insert("mergeStateStatus".into(), s.into());
        }
        if let Some(v) = repo["autoMergeAllowed"].as_bool() {
            fields.insert("autoMergeAllowed".into(), v.into());
        }
        if let Some(v) = pr.get("autoMergeRequest") {
            fields.insert("autoMergeEnabled".into(), (!v.is_null()).into());
        }
        Ok(Some(Value::Object(fields)))
    }
    pub(crate) fn rollup(&self, n: u64, head: &str) -> io::Result<super::checks::Summary> {
        super::checks::branch_summary(&self.0.target, self.0.token.as_deref(), n, head)
    }
    pub(crate) fn create(&self, action: PullAction<'_>) -> io::Result<Value> {
        action.send(
            &format!("{}/pulls", self.0.target.base),
            self.0.token.as_deref(),
        )
    }
}
