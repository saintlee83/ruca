//! The primary issue or review displayed on a plain folder.
use crate::invalid;
use serde::{Deserialize, Serialize};
use serde_json::Number;
use std::io;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LinkedTask {
    provider: String,
    #[serde(rename = "type")]
    kind: String,
    number: Number,
    title: String,
    url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    linear_identifier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    jira_identifier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repo_id: Option<String>,
}

impl LinkedTask {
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
