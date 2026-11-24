use super::GitLab;
use crate::{
    accounts::{self, Service},
    api::read_json,
    invalid,
};
use reqwest::Method;
use serde_json::Value;
use std::{io, path::Path};

pub(crate) struct ReviewStackApi {
    pub(crate) api: GitLab,
    account: Option<(String, String)>,
}

impl ReviewStackApi {
    pub(crate) fn pinned(
        store: &crate::Store,
        project: &crate::Project,
        raw: &str,
    ) -> io::Result<Self> {
        let named = accounts::primary_binding(Service::Gitlab, store, project)?;
        let (instance, token) =
            super::instance::credential_values(named.as_ref().map(|(_, r)| r), None)?;
        let api = GitLab::from_origin(instance, token, raw)?;
        Ok(Self {
            api,
            account: named.map(|(n, r)| (n, r.token_env)),
        })
    }
    pub(crate) fn web(&self) -> &str {
        self.api.instance.as_str().trim_end_matches('/')
    }
    pub(crate) fn slug(&self) -> &str {
        &self.api.project
    }
    pub(crate) fn new(path: &Path, slug: &str) -> io::Result<Self> {
        let named = accounts::selected_with_name(Service::Gitlab, path)?;
        let api = GitLab::for_worktree(path)?;
        if api.instance.as_str() != "https://gitlab.com/" || !api.project.eq_ignore_ascii_case(slug)
        {
            return Err(invalid(
                "Review stacks require the selected GitLab.com origin",
            ));
        }
        Ok(Self {
            api,
            account: named.map(|(name, refs)| (name, refs.token_env)),
        })
    }
    pub(crate) fn pin_project(&mut self, id: u64) {
        self.api
            .base
            .path_segments_mut()
            .unwrap()
            .pop()
            .push(&id.to_string());
    }
    pub(crate) fn same_named_account(&self, other: &Self) -> bool {
        self.account.is_some()
            && self.account == other.account
            && self.api.token == other.api.token
            && self.api.instance == other.api.instance
    }
    pub(crate) fn same(&self, other: &Self) -> bool {
        self.api.instance == other.api.instance
            && self.api.project == other.api.project
            && self.api.token == other.api.token
            && self.account == other.account
    }
    pub(crate) fn authenticated(&self) -> bool {
        self.api.token.is_some()
    }
    pub(crate) fn get(&self, segments: &[&str], query: &[(&str, &str)]) -> io::Result<Value> {
        let mut url = self.api.url(segments);
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query.iter().copied());
        }
        read_json(self.api.send(Method::GET, url, None)?)
    }
}
