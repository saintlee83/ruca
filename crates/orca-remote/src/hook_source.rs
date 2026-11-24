use crate::RuntimeRequest;
use clap::Args;
use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum HookSource {
    Base {
        #[serde(skip_serializing_if = "Option::is_none")]
        base_branch: Option<String>,
    },
    Branch {
        #[serde(rename = "ref")]
        branch: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        base_branch: Option<String>,
    },
}
impl HookSource {
    pub fn refs(&self) -> (Option<&str>, Option<&str>) {
        match self {
            Self::Base { base_branch } => (None, base_branch.as_deref()),
            Self::Branch {
                branch,
                base_branch,
            } => (Some(branch), base_branch.as_deref()),
        }
    }
}
#[derive(Debug, Args)]
pub struct HookSourceArgs {
    /// Preview an existing local branch, falling back to the selected base when it is absent.
    #[arg(long)]
    create_branch: Option<String>,
    /// Select a local base branch, HEAD, or full commit ID.
    #[arg(long)]
    create_base: Option<String>,
    /// Preview the registered default base.
    #[arg(long, conflicts_with_all=["create_base","create_branch"])]
    default_base: bool,
}
impl HookSourceArgs {
    pub fn source(self) -> Option<HookSource> {
        match self.create_branch {
            Some(branch) => Some(HookSource::Branch {
                branch,
                base_branch: self.create_base,
            }),
            None if self.create_base.is_some() || self.default_base => Some(HookSource::Base {
                base_branch: self.create_base,
            }),
            _ => None,
        }
    }
    pub fn request(self, selector: String, check: bool) -> RuntimeRequest {
        match self.source() {
            Some(source) => RuntimeRequest::RepoHookSource {
                selector,
                check,
                source,
            },
            None => RuntimeRequest::RepoHooks { selector, check },
        }
    }
}
