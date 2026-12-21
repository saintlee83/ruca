//! A selected link is the workspace identity for Tasks. A number alone
//! would match unrelated repositories, and a chat can mention many issues.
use super::{Start, branch_name};
use crate::sidebar;
use ruca_workspace::references::Reference;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Task {
    pub url: String,
    pub review: Option<Review>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Review {
    pub repo: String,
    pub number: u64,
    pub head: Option<String>,
    pub fork: bool,
    pub remote: Option<&'static str>,
}

impl Task {
    pub(super) fn linked(url: Option<&str>) -> Option<Self> {
        let link = Reference::parse(url?).ok()?;
        Some(Self {
            url: link.url,
            review: None,
        })
    }

    pub(crate) fn label(&self) -> String {
        Reference::parse(&self.url)
            .map(|r| sidebar::display::link_label(&r))
            .unwrap_or_else(|_| "Linked task".into())
    }
}

impl Review {
    pub(crate) fn url(&self) -> String {
        format!("https://github.com/{}/pull/{}", self.repo, self.number)
    }

    pub(crate) fn start(self, title: &str) -> Start {
        let url = self.url();
        let mut prompt = format!(
            "Review GitHub pull request #{}: {title}\n\n{url}",
            self.number
        );
        prompt.truncate(prompt.floor_char_boundary(super::PROMPT_LIMIT));
        Start {
            branch: branch_name(self.number, title).replacen("issue-", "pr-", 1),
            prompt,
            task: Some(Task {
                url,
                review: Some(self),
            }),
        }
    }
}
