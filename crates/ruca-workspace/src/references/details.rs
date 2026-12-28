//! What the details dialog of a workspace saves: its notes and its links, all of them or nothing.
use super::{Edit, Reference, change_row};
use crate::{
    Project, ProjectKind, Store, Workspace, github, invalid,
    lineage::{Checkout, WorkspaceIdentity},
    project_index,
    workspace_meta::{NOTES_CHANGED, Patch, PullLink},
    workspaces,
};
use std::io;

#[derive(Default)]
pub struct LinkEdits {
    /// The items to link, each with its title.
    pub add: Vec<(Reference, String)>,
    /// The keys of the links to remove.
    pub remove: Vec<String>,
    /// The workspace shows no pull request. The first one added from its origin or upstream
    /// becomes the one whose checks it shows.
    pub adopt_pull: bool,
}

impl LinkEdits {
    pub fn is_empty(&self) -> bool {
        self.add.is_empty() && self.remove.is_empty()
    }
}

fn gone() -> io::Error {
    invalid(
        "This workspace was removed or replaced after its details were opened. Nothing was saved.",
    )
}

impl Store {
    /// Writes `patch` and `links` together. `identity` is the workspace the details were opened
    /// for, and `notes` what its notes were then: another checkout at its path, and notes
    /// written elsewhere meanwhile, are left as they are.
    pub fn save_workspace_details(
        &self,
        project: &Project,
        ws: &Workspace,
        identity: Option<&WorkspaceIdentity>,
        notes: &str,
        patch: Patch,
        links: &LinkEdits,
    ) -> io::Result<()> {
        patch.validate()?;
        // Git is asked before the catalog is locked.
        let mut pulls = links.add.iter().filter_map(|(link, _)| PullLink::of(link));
        let pull = pulls.find(|pull| {
            links.adopt_pull && github::remote_of(&project.path, &pull.repo).is_some()
        });
        let missing = |error: io::Error| match error.kind() {
            io::ErrorKind::NotFound => gone(),
            _ => error,
        };
        self.change_catalog(|c| {
            let at = project_index(&c.projects, &project.path).map_err(missing)?;
            let p = c.projects[at].clone();
            let rows = workspaces(&p).map_err(missing)?;
            if p.kind != project.kind || !rows.iter().any(|w| w.path == ws.path) {
                return Err(gone());
            }
            let git = p.kind == ProjectKind::Git;
            let checkout = git
                .then(|| Checkout::for_references(&p.path, &ws.path).ok())
                .flatten();
            if identity
                .is_some_and(|seen| Some(seen) != c.workspace_identity(&p, checkout).as_ref())
            {
                return Err(gone());
            }
            if !links.is_empty() {
                c.bind_references(&p, &ws.path, None)?;
                let rows = c
                    .references
                    .entry(p.path.clone())
                    .or_default()
                    .entry(ws.path.clone())
                    .or_default();
                rows.retain(|row| {
                    !links.remove.contains(&row.key)
                        && !Reference::parse(&row.url).is_ok_and(|r| links.remove.contains(&r.key))
                });
                if git {
                    for (link, _) in &links.add {
                        change_row(rows, link.clone(), Edit::Select)?;
                    }
                }
            }
            let meta = c
                .metadata
                .entry(p.path.clone())
                .or_default()
                .entry(ws.path.clone())
                .or_default();
            if patch.comment.is_some() && meta.comment != notes {
                return Err(invalid(NOTES_CHANGED));
            }
            patch.apply(meta);
            if !git {
                if !links.is_empty() {
                    meta.folder.edit_links(&links.add, &links.remove)?;
                }
                return meta.folder.touch();
            }
            if let Some(linked) = &mut meta.pull
                && linked
                    .reference()
                    .is_some_and(|r| links.remove.contains(&r.key))
            {
                linked.hidden = true;
            }
            if let Some(pull) = pull {
                meta.adopt_pull(pull);
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path, process::Command, sync::Arc};

    fn git(path: &Path, args: &[&str]) {
        let output = Command::new("git")
            .current_dir(path)
            .args(["-c", "user.name=Test", "-c", "user.email=t@example.invalid"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    struct Repo {
        store: Store,
        project: Project,
        topic: Workspace,
        root: tempfile::TempDir,
    }

    fn repo() -> io::Result<Repo> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("repo");
        fs::create_dir(&path)?;
        git(&path, &["init", "-q", "-b", "main"]);
        git(&path, &["commit", "-q", "--allow-empty", "-m", "initial"]);
        let origin = "https://github.com/team/app.git";
        git(&path, &["remote", "add", "origin", origin]);
        let store = Store::new(root.path().join("profile"));
        let project = store.add(&path)?;
        let topic = store.create_worktree(&project, "topic", Some(&root.path().join("topic")))?;
        Ok(Repo {
            store,
            project,
            topic,
            root,
        })
    }

    fn link(url: &str) -> (Reference, String) {
        (Reference::parse(url).unwrap(), "A title".into())
    }

    fn adding(urls: &[&str]) -> LinkEdits {
        LinkEdits {
            add: urls.iter().map(|url| link(url)).collect(),
            adopt_pull: true,
            ..Default::default()
        }
    }

    fn removing(url: &str) -> LinkEdits {
        LinkEdits {
            remove: vec![link(url).0.key],
            ..Default::default()
        }
    }

    const ISSUE: &str = "https://github.com/team/app/issues/7";
    const LINEAR: &str = "https://linear.app/team/issue/ENG-1";
    const JIRA: &str = "https://team.atlassian.net/browse/DEV-3";
    const PULL: &str = "https://github.com/Team/App/pull/9";

    impl Repo {
        fn identity(&self, ws: &Workspace) -> io::Result<Arc<WorkspaceIdentity>> {
            let mut rows = self
                .store
                .workspace_details(&self.project, std::slice::from_ref(ws))?;
            Ok(rows.remove(&ws.path).unwrap().identity.unwrap())
        }

        fn links(&self, ws: &Workspace) -> io::Result<Vec<(String, bool)>> {
            let rows = self.store.references(&self.project.path, &ws.path)?;
            Ok(rows.into_iter().map(|r| (r.url, r.selected)).collect())
        }

        fn pull(&self, ws: &Workspace) -> io::Result<Option<PullLink>> {
            let rows = self.store.project_metadata(&self.project)?;
            Ok(rows.get(&ws.path).and_then(|m| m.pull.clone()))
        }

        fn save(&self, ws: &Workspace, patch: Patch, links: &LinkEdits) -> io::Result<()> {
            let seen = self.identity(ws)?;
            self.store
                .save_workspace_details(&self.project, ws, Some(&*seen), "", patch, links)
        }
    }

    #[test]
    fn links_of_every_kind_stay_beside_each_other_and_beside_changes_made_elsewhere()
    -> io::Result<()> {
        let f = repo()?;
        let primary = f.store.workspaces(&f.project, false)?.remove(0);
        assert!(primary.is_main);
        for ws in [&primary, &f.topic] {
            // Kept by the command line, and by a chat that mentioned it.
            f.store.edit_reference(&f.project, ws, JIRA, true)?;
            let chat = uuid::Uuid::new_v4();
            let seen = [Reference::parse(ISSUE)?];
            f.store
                .observe_chat_references(&ws.path, chat, "claude", &seen)?;
            f.store.workspace_metadata(
                &f.project,
                ws,
                Patch {
                    status: Some("review".into()),
                    pinned: Some(true),
                    ..Default::default()
                },
            )?;
            let patch = Patch {
                name: Some("Layout".into()),
                ..Default::default()
            };
            f.save(ws, patch, &adding(&[LINEAR, ISSUE]))?;
            let url = |url: &str, selected| (url.to_owned(), selected);
            assert_eq!(
                f.links(ws)?,
                [url(JIRA, false), url(ISSUE, true), url(LINEAR, true)]
            );
            let meta = f.store.project_metadata(&f.project)?.remove(&ws.path);
            let meta = meta.unwrap();
            assert_eq!(meta.name.as_deref(), Some("Layout"));
            assert_eq!(meta.status.as_deref(), Some("review"));
            assert!(meta.pinned && meta.pull.is_none());

            f.save(ws, Patch::default(), &removing(ISSUE))?;
            // One that is gone already is no error.
            f.save(ws, Patch::default(), &removing(ISSUE))?;
            assert_eq!(f.links(ws)?, [url(JIRA, false), url(LINEAR, true)]);
        }
        Ok(())
    }

    #[test]
    fn the_linear_issue_linked_first_stays_the_current_one() -> io::Result<()> {
        let f = repo()?;
        let ws = &f.topic;
        let current = || -> io::Result<Option<String>> {
            let issue = f.store.current_linear_issue(&f.project.path, &ws.path)?;
            Ok(issue.map(|issue| issue.identifier))
        };
        // Listed before the other one, but not linked by the user yet.
        let second = "https://linear.app/team/issue/ENG-2";
        f.store.edit_reference(&f.project, ws, second, true)?;
        f.save(ws, Patch::default(), &adding(&[LINEAR]))?;
        f.save(ws, Patch::default(), &adding(&[second]))?;
        assert_eq!(current()?.as_deref(), Some("ENG-1"));
        f.save(ws, Patch::default(), &removing(LINEAR))?;
        assert_eq!(current()?.as_deref(), Some("ENG-2"));
        Ok(())
    }

    #[test]
    fn nothing_is_saved_over_newer_notes_or_for_a_workspace_that_was_replaced() -> io::Result<()> {
        let f = repo()?;
        let notes = || Patch {
            name: Some("Typed".into()),
            comment: Some("Typed".into()),
            ..Default::default()
        };
        let newer = Patch {
            comment: Some("Newer".into()),
            ..Default::default()
        };
        f.store.workspace_metadata(&f.project, &f.topic, newer)?;
        let before = fs::read(f.root.path().join("profile/projects.json"))?;
        let error = f.save(&f.topic, notes(), &adding(&[ISSUE])).unwrap_err();
        assert_eq!(error.to_string(), NOTES_CHANGED);
        let long = Patch {
            name: Some("x".repeat(200)),
            ..Default::default()
        };
        assert!(f.save(&f.topic, long, &adding(&[ISSUE])).is_err());

        let seen = f.identity(&f.topic)?;
        let save = |patch| {
            let edits = adding(&[ISSUE]);
            f.store
                .save_workspace_details(&f.project, &f.topic, Some(&*seen), "", patch, &edits)
                .unwrap_err()
                .to_string()
        };
        git(&f.project.path, &["worktree", "remove", "../topic"]);
        assert_eq!(save(notes()), gone().to_string());
        git(
            &f.project.path,
            &["worktree", "add", "-q", "../topic", "topic"],
        );
        assert_eq!(save(Patch::default()), gone().to_string());
        assert_eq!(
            fs::read(f.root.path().join("profile/projects.json"))?,
            before
        );
        f.store.remove(&f.project.path)?;
        assert_eq!(save(notes()), gone().to_string());
        Ok(())
    }

    #[test]
    fn the_first_pull_request_of_the_origin_becomes_the_one_shown_until_it_is_unlinked()
    -> io::Result<()> {
        let f = repo()?;
        let ws = &f.topic;
        let none = Patch::default;
        f.save(ws, none(), &adding(&["https://github.com/fork/app/pull/9"]))?;
        assert_eq!(f.pull(ws)?, None);
        let known = LinkEdits {
            adopt_pull: false,
            ..adding(&[PULL])
        };
        f.save(ws, none(), &known)?;
        assert_eq!(f.pull(ws)?, None);
        f.save(ws, none(), &adding(&[ISSUE, PULL]))?;
        let shown = |number, hidden| {
            Some(PullLink {
                repo: "Team/App".into(),
                number,
                hidden,
                ..Default::default()
            })
        };
        assert_eq!(f.pull(ws)?, shown(9, false));
        let second = "https://github.com/Team/App/pull/10";
        f.save(ws, none(), &adding(&[second]))?;
        assert_eq!(f.pull(ws)?, shown(9, false));
        f.save(ws, none(), &removing(PULL))?;
        assert_eq!(f.pull(ws)?, shown(9, true));
        assert!(!f.links(ws)?.iter().any(|(url, _)| url == PULL));
        f.save(ws, none(), &adding(&[PULL]))?;
        assert_eq!(f.pull(ws)?, shown(9, false));
        // Nor does one linked and unlinked later bring back one that was unlinked.
        f.save(ws, none(), &removing(PULL))?;
        f.save(
            ws,
            none(),
            &adding(&["https://github.com/Team/App/pull/11"]),
        )?;
        f.save(ws, none(), &removing("https://github.com/Team/App/pull/11"))?;
        assert!(f.pull(ws)?.unwrap().hides(Some("team/app"), 9));
        Ok(())
    }

    #[test]
    fn a_workspace_made_for_a_pull_request_of_the_origin_shows_it() -> io::Result<()> {
        let f = repo()?;
        let made = |url: &str, adopt| -> io::Result<_> {
            let ws =
                f.store
                    .create_worktree(&f.project, &uuid::Uuid::new_v4().to_string(), None)?;
            let checkout = Checkout::read(&f.project.path, &ws.path)?;
            f.store
                .link_created_task(&f.project, &ws, url, &checkout, adopt)?;
            assert_eq!(f.links(&ws)?, [(url.to_owned(), true)]);
            Ok(f.pull(&ws)?.map(|pull| (pull.repo, pull.number)))
        };
        assert_eq!(made(PULL, true)?, Some(("Team/App".into(), 9)));
        // Its branch has one of its own, and the others are not one of the origin.
        assert_eq!(made(PULL, false)?, None);
        assert_eq!(made(ISSUE, true)?, None);
        let other = "https://github.com/fork/app/pull/9";
        assert_eq!(made(other, true)?, None);
        // Unless that is the project this one is a fork of.
        let address = "git@github.com:fork/app.git";
        git(&f.project.path, &["remote", "add", "upstream", address]);
        let there = Some(("fork/app".to_owned(), 9));
        assert_eq!(made(other, true)?, there);
        f.save(&f.topic, Patch::default(), &adding(&[other]))?;
        assert_eq!(
            f.pull(&f.topic)?.map(|pull| (pull.repo, pull.number)),
            there
        );
        Ok(())
    }

    #[test]
    fn a_folder_without_git_links_its_first_item_as_the_main_one() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("folder");
        fs::create_dir(&path)?;
        let store = Store::new(root.path().join("profile"));
        let project = store.add(&path)?;
        let ws = store.workspaces(&project, false)?.remove(0);
        store.edit_reference(&project, &ws, JIRA, true)?;
        let save = |links: &LinkEdits| {
            let details = store.workspace_details(&project, std::slice::from_ref(&ws))?;
            let seen = details[&ws.path].identity.clone();
            store.save_workspace_details(
                &project,
                &ws,
                seen.as_deref(),
                "",
                Patch::default(),
                links,
            )
        };
        let links = || -> io::Result<Vec<(String, bool)>> {
            let rows = store.references(&project.path, &ws.path)?;
            Ok(rows.into_iter().map(|r| (r.url, r.selected)).collect())
        };
        save(&adding(&[ISSUE, PULL]))?;
        let url = |url: &str, selected| (url.to_owned(), selected);
        assert_eq!(
            links()?,
            [url(JIRA, false), url(ISSUE, true), url(PULL, false)]
        );
        save(&LinkEdits {
            remove: vec![link(ISSUE).0.key, link(JIRA).0.key],
            ..Default::default()
        })?;
        assert_eq!(links()?, [url(PULL, true)]);
        // Registered again, it is not the folder whose details were open.
        let details = store.workspace_details(&project, std::slice::from_ref(&ws))?;
        let seen = details[&ws.path].identity.clone();
        store.remove(&path)?;
        store.add(&path)?;
        let again = store.save_workspace_details(
            &project,
            &ws,
            seen.as_deref(),
            "",
            Patch::default(),
            &adding(&[ISSUE]),
        );
        assert_eq!(again.unwrap_err().to_string(), gone().to_string());
        assert!(links()?.is_empty());
        Ok(())
    }
}
