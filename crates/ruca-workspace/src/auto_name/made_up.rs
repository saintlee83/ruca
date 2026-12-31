//! The names the desktop's dialog makes up for a workspace that was given none. The window has
//! an agent replace one after the user's first prompt, at the owner's own wish and with Git
//! itself. What a paired client may have renamed stays with [`Target::capture`].
use super::*;
use crate::{git, index::activity, local_base};
use std::collections::BTreeSet;

/// Orca's longest name for a branch.
const WORDS: usize = 4;

/// What stands before the name the dialog made up, if `branch` ends in one.
pub(super) fn prefix(branch: &str) -> Option<&str> {
    let (prefix, stamp) = branch.rsplit_once("workspace-")?;
    ((1..=4).contains(&stamp.len())
        && stamp
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
    .then_some(prefix)
}

/// The words of `text` in a branch's spelling, as Orca writes them.
fn kebab(text: &str) -> String {
    text.to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

/// A workspace that just got its name.
pub struct Named {
    pub project: Project,
    pub path: PathBuf,
    /// The branch it is on, renamed or not.
    pub branch: String,
    /// Why Git did not rename the branch, when it was asked to.
    pub refused: Option<String>,
}

impl Store {
    /// Keeps that nobody chose the name of this new workspace. Comes before its creation is
    /// recorded, which leaves this alone.
    pub fn remember_made_up_name(
        &self,
        project: &Project,
        workspace: &Workspace,
        pin: &Checkout,
    ) -> io::Result<()> {
        self.change_catalog(|catalog| {
            remember(catalog, project, workspace, pin);
            Ok(())
        })
    }
}

impl Target {
    /// The workspace in `folder`, if it still goes by a name the dialog made up.
    pub fn made_up(store: &Store, folder: &Path) -> Option<Self> {
        let path = crate::canonical_path(folder).ok()?;
        let mut catalog = store.catalog().ok()?;
        let (project, checkout) = catalog
            .projects
            .iter()
            .filter(|p| catalog.worktree_lineage.contains_key(&p.path))
            .find_map(|p| Some((p.clone(), Checkout::read(&p.path, &path).ok()?)))?;
        let record = catalog
            .worktree_lineage
            .get_mut(&project.path)?
            .automatic(&path, &checkout)?;
        prefix(&record.original)?;
        let target = Self {
            identity: record.identity,
            branch: record.original.clone(),
            registration: None,
            project,
            path,
            checkout,
        };
        let waits = target.current(&mut catalog).is_ok_and(State::eligible)
            && target.is_on_branch().unwrap_or(false);
        waits.then_some(target)
    }

    /// Whether the workspace still has the branch it was made with. Any other is the user's.
    fn is_on_branch(&self) -> io::Result<bool> {
        Ok(crate::workspaces(&self.project)?
            .iter()
            .any(|w| w.path == self.path && w.branch.as_ref() == Some(&self.branch)))
    }

    /// The name in what an agent said. A sentence is none: it is a refusal or a question. Nor is
    /// one word, such as `Sure` or `null`: it was asked for more.
    fn slug(&self, said: &str) -> Option<String> {
        let said = said.rsplit(':').next()?;
        if said.split_whitespace().count() > WORDS {
            return None;
        }
        let said = Some(kebab(said)).filter(|said| said.contains('-'))?;
        // An agent can see the branch it runs on, and repeat what stands before its name.
        let own = said
            .strip_prefix(&kebab(prefix(&self.branch)?))
            .and_then(|rest| rest.strip_prefix('-'))
            .unwrap_or(&said);
        let slug = own.split('-').take(WORDS).collect::<Vec<_>>().join("-");
        (valid_slug(&slug) && prefix(&slug).is_none()).then_some(slug)
    }

    /// Every ref of the repository, in lower case as some file systems compare them.
    fn refs(&self) -> io::Result<Vec<String>> {
        let refs = git::git(&self.project.path)
            .args(["for-each-ref", "--format=%(refname)"])
            .output()?;
        let refs = git::checked(refs)?;
        let refs = String::from_utf8_lossy(&refs);
        Ok(refs.lines().map(str::to_lowercase).collect())
    }

    /// `slug`, with a number if a branch, a tag or another workspace has that name.
    fn free(&self, catalog: &Catalog, refs: &[String], slug: &str) -> io::Result<String> {
        let names: BTreeSet<String> = catalog
            .metadata
            .get(&self.project.path)
            .into_iter()
            .flatten()
            .filter(|(path, _)| **path != self.path)
            .filter_map(|(_, meta)| Some(meta.name.as_ref()?.to_lowercase()))
            .collect();
        let taken = |slug: &str| {
            let branch = self.with_prefix(slug).to_lowercase();
            names.contains(&title(slug).to_lowercase())
                || refs.iter().any(|name| {
                    name.strip_prefix("refs/heads/")
                        .or_else(|| name.strip_prefix("refs/tags/"))
                        .or_else(|| Some(name.strip_prefix("refs/remotes/")?.split_once('/')?.1))
                        .and_then(|name| name.strip_prefix(&branch))
                        // A folder of branches is in the way too.
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
                })
        };
        std::iter::once(slug.to_owned())
            .chain((2..100).map(|n| format!("{slug}-{n}")))
            .find(|slug| !taken(slug))
            .ok_or_else(|| invalid(format!("Too many branches are named {slug}")))
    }

    fn with_prefix(&self, slug: &str) -> String {
        format!("{}{slug}", prefix(&self.branch).unwrap_or_default())
    }

    /// Whether only this workspace knows the branch by its name: it was not pushed, also under
    /// another name, no other worktree has it, and nothing else goes by it: a branch that
    /// follows it, the base of the project, or what a tool for stacked branches keeps, which is
    /// a ref or a setting.
    fn is_private(&self, catalog: &Catalog, refs: &[String]) -> io::Result<bool> {
        let repo = &self.project.path;
        let copy = format!("/{}", self.branch.to_lowercase());
        let full = format!("refs/heads/{}", self.branch);
        let names_it = |name: &str| name == self.branch || name == full;
        let base = catalog.repo_settings.get(repo);
        let base = base.and_then(|saved| saved.settings.base_ref.as_deref());
        if base.is_some_and(names_it)
            || refs
                .iter()
                .any(|name| !name.starts_with("refs/heads/") && name.ends_with(&copy))
        {
            return Ok(false);
        }
        let config = git::git(repo).args(["config", "--list", "-z"]).output()?;
        let config = git::checked(config)?;
        let config = String::from_utf8_lossy(&config);
        let pushed = format!("branch.{}.merge", self.branch);
        if config
            .split('\0')
            .filter_map(|entry| entry.split_once('\n'))
            .any(|(key, value)| key == pushed || names_it(value))
        {
            return Ok(false);
        }
        Ok(match local_base::usage(repo, &full)? {
            local_base::Use::CheckedOut(Some(owner)) => crate::canonical_path(&owner)? == self.path,
            _ => false,
        })
    }

    fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        let renamed = git::git(&self.path)
            .args(local_base::NO_HOOKS)
            .args(["branch", "-m", "--", from, to])
            .output()?;
        git::checked(renamed).map(|_| ())
    }

    /// Names the workspace after what an agent `said`, once and for all. Its branch follows
    /// unless somebody else may know it by its name, and its folder never does: terminals and
    /// agents run there. None if it was named, moved to another branch, archived or removed by
    /// now.
    pub fn name(&self, store: &Store, said: &str) -> io::Result<Option<Named>> {
        // Before the catalog, which a window can need while Ruca writes to Git there.
        let quiet = activity::try_exclusive(store.profile_dir(), &self.path);
        store.change_catalog_if(|catalog| {
            if !self.current(catalog).is_ok_and(State::eligible) || !self.is_on_branch()? {
                return Ok((None, false));
            }
            let slug = self
                .slug(said)
                .ok_or_else(|| invalid("The agent’s answer has no name in it"))?;
            let refs = self.refs()?;
            let slug = self.free(catalog, &refs, &slug)?;
            let mut named = Named {
                project: self.project.clone(),
                path: self.path.clone(),
                branch: self.branch.clone(),
                refused: None,
            };
            // What cannot be told, or while Ruca writes to Git there, counts as known.
            if quiet.is_ok() && self.is_private(catalog, &refs).unwrap_or(false) {
                let branch = self.with_prefix(&slug);
                match self.rename(&self.branch, &branch) {
                    Ok(()) => {
                        self.renamed_branch(catalog, &branch);
                        named.branch = branch;
                    }
                    Err(error) => {
                        // Git moves the branch before its settings, so it can fail halfway.
                        let old = format!("refs/heads/{}", self.branch);
                        if local_base::absent(&self.path, &old) {
                            let _ = self.rename(&branch, &self.branch);
                        }
                        let error = error.to_string();
                        named.refused = error.lines().next().map(str::to_owned);
                    }
                }
            }
            self.record(catalog)?.state = State::Renamed;
            self.show(catalog, title(&slug));
            Ok((Some(named), true))
        })
    }
}
