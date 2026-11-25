//! The primary issue or review displayed on a plain folder.
use crate::{invalid, references::Reference};
use serde::{Deserialize, Serialize};
use serde_json::Number;
use std::io;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LinkedTask {
    pub(super) provider: String,
    #[serde(rename = "type")]
    pub(super) kind: String,
    pub(super) number: Number,
    pub(super) title: String,
    pub(super) url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) linear_identifier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) jira_identifier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) repo_id: Option<String>,
}

impl LinkedTask {
    pub(super) fn reference(&self) -> Option<Reference> {
        let r = Reference::parse(&self.url).ok()?;
        if self.provider != r.provider || self.kind != r.kind {
            return None;
        }
        if let Some(key) = r.identifier.as_deref() {
            let supplied = if r.provider == "jira" {
                &self.jira_identifier
            } else {
                &self.linear_identifier
            };
            if supplied
                .as_deref()
                .is_some_and(|s| !s.eq_ignore_ascii_case(key))
            {
                return None;
            }
        } else if self.number.as_u64() != Some(r.number) {
            return None;
        }
        Some(r)
    }

    pub(super) fn normalize(&mut self) -> io::Result<()> {
        let err = || invalid("Invalid primary issue or review");
        self.title = self.title.trim().to_owned();
        self.url = self.url.trim().to_owned();
        if !matches!(
            self.provider.as_str(),
            "github" | "gitlab" | "linear" | "jira"
        ) || !matches!(self.kind.as_str(), "issue" | "pr" | "mr")
            || self.title.is_empty()
            || self.title.len() > 4096
            || self.title.chars().any(char::is_control)
            || self.url.len() > 4096
            || self.url.chars().any(char::is_control)
        {
            return Err(err());
        }
        let url = reqwest::Url::parse(&self.url).map_err(|_| err())?;
        if !matches!(url.scheme(), "https" | "http")
            || !url.has_host()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(err());
        }
        for field in [
            &mut self.repo_id,
            &mut self.linear_identifier,
            &mut self.jira_identifier,
        ] {
            *field = field
                .take()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            if field
                .as_deref()
                .is_some_and(|s| s.len() > 1024 || s.chars().any(char::is_control))
            {
                return Err(err());
            }
        }
        Ok(())
    }
}
