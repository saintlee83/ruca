//! The pull request a workspace is linked to by hand. Nothing here is written to GitHub.
use super::Metadata;
use crate::{
    Project, ProjectKind, Store, Workspace, invalid, project_index, references::Reference,
    workspaces,
};
use serde::{Deserialize, Serialize};
use std::io;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PullLink {
    /// `owner/name` of the origin repository when it was linked.
    pub repo: String,
    pub number: u64,
    /// Unlinked: the branch may offer this pull request, but the workspace hides it.
    pub hidden: bool,
    /// Those unlinked before this choice, each with its repository. They stay hidden.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub also_hidden: Vec<(String, u64)>,
}

impl PullLink {
    /// The number to show, unless `repo` says that the origin has changed since.
    pub fn linked(&self, repo: Option<&str>) -> Option<u64> {
        (!self.hidden && self.applies(repo)).then_some(self.number)
    }

    pub fn hides(&self, repo: Option<&str>, number: u64) -> bool {
        let same = |its: &str, other| {
            other == number && repo.is_none_or(|repo| repo.eq_ignore_ascii_case(its))
        };
        let mut before = self.also_hidden.iter();
        self.hidden && same(&self.repo, self.number) || before.any(|(repo, n)| same(repo, *n))
    }

    /// This choice in the place of the one before, which only a new link of its own brings back.
    fn after(mut self, before: Option<Self>) -> Self {
        let before = before.unwrap_or_default();
        self.also_hidden = before.also_hidden;
        if before.hidden {
            self.also_hidden.push((before.repo, before.number));
        }
        let own =
            |(repo, n): &(String, u64)| *n == self.number && repo.eq_ignore_ascii_case(&self.repo);
        self.also_hidden.retain(|other| !own(other));
        self
    }

    /// The pull request as a link, to compare it with the workspace's other ones.
    pub fn reference(&self) -> Option<Reference> {
        let url = format!("https://github.com/{}/pull/{}", self.repo, self.number);
        Reference::parse(&url).ok()
    }

    /// The pull request a link names, when it is one of GitHub.com.
    pub(crate) fn of(link: &Reference) -> Option<Self> {
        let path = link.url.strip_prefix("https://github.com/")?;
        Some(Self {
            repo: path.split_once("/pull/")?.0.to_owned(),
            number: link.number,
            ..Default::default()
        })
    }

    fn applies(&self, repo: Option<&str>) -> bool {
        repo.is_none_or(|repo| repo.eq_ignore_ascii_case(&self.repo))
    }
}

impl Metadata {
    /// Shows `pull` with the workspace, unless another one of its repository is linked.
    pub(crate) fn adopt_pull(&mut self, pull: PullLink) {
        let linked = self.pull.as_ref();
        if linked.is_none_or(|link| link.linked(Some(&pull.repo)).is_none()) {
            self.pull = Some(pull.after(self.pull.take()));
        }
    }
}

impl Store {
    /// Links `ws` to a pull request, or hides one. The last choice replaces the one before, but
    /// what was hidden stays so.
    pub fn set_pull_link(
        &self,
        project: &Project,
        ws: &Workspace,
        link: PullLink,
    ) -> io::Result<()> {
        if link.number == 0 || link.repo.split('/').filter(|s| !s.is_empty()).count() != 2 {
            return Err(invalid("Expected a pull request of a GitHub repository"));
        }
        crate::reach::answers(&project.path)?;
        self.change_catalog(|c| {
            let p = &c.projects[project_index(&c.projects, &project.path)?];
            if p.kind != ProjectKind::Git || !workspaces(p)?.iter().any(|w| w.path == ws.path) {
                return Err(invalid("The workspace is no longer available"));
            }
            let rows = c.metadata.entry(p.path.clone()).or_default();
            let row = rows.entry(ws.path.clone()).or_default();
            row.pull = Some(link.after(row.pull.take()));
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace_meta::{Metadata, Patch};
    use std::{path::Path, process::Command};

    #[test]
    fn a_link_is_kept_beside_the_notes_and_the_last_choice_wins() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo)?;
        assert!(
            Command::new("git")
                .args(["init", "-q"])
                .current_dir(&repo)
                .status()?
                .success()
        );
        let store = Store::new(root.path().join("state"));
        let project = store.add(&repo)?;
        let ws = store.workspaces(&project, false)?.remove(0);
        let link = PullLink {
            repo: "team/app".into(),
            number: 7,
            ..Default::default()
        };
        store.set_pull_link(&project, &ws, link.clone())?;
        let patch = Patch {
            comment: Some("Note".into()),
            ..Default::default()
        };
        store.workspace_metadata(&project, &ws, patch)?;
        let read = |path: &Path| -> io::Result<Metadata> {
            Ok(store.project_metadata(&project)?.remove(path).unwrap())
        };
        assert_eq!(read(&ws.path)?.pull.as_ref(), Some(&link));
        assert_eq!(read(&ws.path)?.comment, "Note");
        let hidden = PullLink {
            hidden: true,
            ..link.clone()
        };
        store.set_pull_link(&project, &ws, hidden.clone())?;
        assert_eq!(read(&ws.path)?.pull.as_ref(), Some(&hidden));
        // Another one linked and unlinked in between does not bring it back. A link of its own does.
        let other = |hidden| PullLink {
            number: 8,
            hidden,
            ..link.clone()
        };
        let choose = |choice| -> io::Result<PullLink> {
            store.set_pull_link(&project, &ws, choice)?;
            Ok(read(&ws.path)?.pull.unwrap())
        };
        let hides = |choice: &PullLink| [7, 8].map(|n| choice.hides(Some("Team/app"), n));
        let chosen = choose(other(false))?;
        assert_eq!(
            (chosen.linked(None), hides(&chosen)),
            (Some(8), [true, false])
        );
        let chosen = choose(other(true))?;
        assert_eq!((chosen.linked(None), hides(&chosen)), (None, [true, true]));
        assert!(!chosen.hides(Some("other/app"), 7));
        let chosen = choose(link.clone())?;
        assert_eq!(
            (chosen.linked(None), hides(&chosen)),
            (Some(7), [false, true])
        );
        let chosen = choose(hidden.clone())?;
        assert_eq!(chosen.also_hidden, [("team/app".to_owned(), 8)]);

        let mut gone = ws.clone();
        gone.path = root.path().join("gone");
        assert!(store.set_pull_link(&project, &gone, link.clone()).is_err());
        let nowhere = PullLink {
            repo: "app".into(),
            ..link.clone()
        };
        assert!(store.set_pull_link(&project, &ws, nowhere).is_err());

        assert_eq!(link.linked(None), Some(7));
        assert_eq!(link.linked(Some("Team/App")), Some(7));
        assert_eq!(link.linked(Some("other/app")), None);
        assert!(hidden.hides(Some("team/app"), 7) && hidden.linked(None).is_none());
        assert!(!hidden.hides(Some("team/app"), 8) && !hidden.hides(Some("other/app"), 7));
        Ok(())
    }
}
