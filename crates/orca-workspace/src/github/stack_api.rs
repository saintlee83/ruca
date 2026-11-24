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
        let selected = Selection::pinned(store, project, origin)?;
        if selected.target.web != PUBLIC || selected.token.is_none() {
            return Err(invalid(
                "Select an authenticated GitHub.com account for the review grant",
            ));
        }
        Ok(Self(selected))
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
    pub(crate) fn create(&self, action: PullAction<'_>) -> io::Result<Value> {
        action.send(
            &format!("{}/pulls", self.0.target.base),
            self.0.token.as_deref(),
        )
    }
}
