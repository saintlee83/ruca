//! Create a top-level branch at the exact commit shown in the agent
//! context preview. A fork never updates the base or runs setup hooks.
use super::*;
use crate::{Store, lineage::Checkout};

pub(super) fn verify(
    store: &Store,
    project: &Project,
    source: &Workspace,
    identity: &Checkout,
) -> io::Result<()> {
    if project.kind != ProjectKind::Git
        || source.branch.as_deref().is_none_or(str::is_empty)
        || !source.head.as_deref().is_some_and(|id| {
            matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit())
        })
        || store.get(&project.path)? != *project
        || Checkout::read(&project.path, &source.path)? != *identity
        || !store.workspaces(project, false)?.contains(source)
    {
        return Err(invalid(
            "The source checkout, branch or commit changed. Reopen Fork Agent Session to review it.",
        ));
    }
    Ok(())
}

impl Store {
    pub fn create_agent_fork(
        &self,
        project: &Project,
        source: &Workspace,
        identity: &Checkout,
        branch: &str,
        destination: &Path,
    ) -> io::Result<Workspace> {
        verify(self, project, source, identity)?;
        check_branch(&project.path, branch)?;
        let own = self.own_worktree_root(project)?;
        let parent = destination
            .parent()
            .filter(|p| p.is_absolute())
            .ok_or_else(|| invalid("Choose an absolute worktree directory."))?;
        if destination.components().any(|c| {
            matches!(c, std::path::Component::ParentDir)
                || c.as_os_str().eq_ignore_ascii_case(".git")
        }) {
            return Err(invalid("Choose a worktree directory outside Git metadata."));
        }
        let mut anchor = parent;
        while !anchor.try_exists()? {
            anchor = anchor
                .parent()
                .ok_or_else(|| invalid("Missing worktree parent directory."))?;
        }
        let target =
            directory(anchor)?.join(parent.strip_prefix(anchor).map_err(io::Error::other)?);
        // The project's own folder can be in its checkout, where Git ignores it.
        if own.as_ref() != Some(&target)
            && (target.starts_with(&project.path) || target.starts_with(&source.path))
            || target
                .components()
                .any(|c| c.as_os_str().eq_ignore_ascii_case(".git"))
        {
            return Err(invalid(
                "Choose a worktree directory outside the source checkout.",
            ));
        }
        fs::create_dir_all(&target)?;
        if directory(parent)? != target {
            return Err(invalid(
                "The worktree directory changed. Check its path before retrying.",
            ));
        }
        add_worktree(
            self.profile_dir(),
            project,
            branch,
            destination,
            false,
            Start::Fork(source, identity),
            None,
            Files::default(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(path: &Path, args: &[&str]) -> io::Result<()> {
        checked(
            git(path)
                .args([
                    "-c",
                    "user.name=local",
                    "-c",
                    "user.email=test@example.invalid",
                ])
                .args(args)
                .output()?,
        )?;
        Ok(())
    }

    fn fixture(root: &Path) -> io::Result<(Store, Project, Workspace, Checkout)> {
        let repo = root.join("repo");
        fs::create_dir(&repo)?;
        run(&repo, &["init", "-q", "-b", "main"])?;
        run(&repo, &["commit", "--allow-empty", "-qm", "first"])?;
        let store = Store::new(root.join("state"));
        let project = store.add(&repo)?;
        let source = store.workspaces(&project, false)?.remove(0);
        let identity = Checkout::read(&project.path, &source.path)?;
        Ok((store, project, source, identity))
    }

    #[test]
    fn refuses_a_different_checkout_even_with_the_same_path_branch_and_commit() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let (store, project, source, identity) = fixture(temp.path())?;
        fs::rename(&source.path, temp.path().join("original"))?;
        run(temp.path(), &["clone", "-q", "--local", "original", "repo"])?;
        assert!(store.workspaces(&project, false)?.contains(&source));
        let target = temp.path().join("forks/new");
        assert!(
            store
                .create_agent_fork(&project, &source, &identity, "new", &target)
                .is_err()
        );
        assert!(!target.parent().unwrap().exists());
        assert_eq!(store.workspaces(&project, false)?.len(), 1);
        Ok(())
    }

    #[test]
    fn rejects_changed_heads_or_destinations_redirected_inside_the_checkout() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let (store, project, source, identity) = fixture(temp.path())?;
        let attempt =
            |dest: &Path| store.create_agent_fork(&project, &source, &identity, "fork", dest);
        assert!(attempt(&source.path.join("nested/fork")).is_err());
        #[cfg(unix)]
        {
            let alias = temp.path().join("alias");
            std::os::unix::fs::symlink(&source.path, &alias)?;
            assert!(attempt(&alias.join("nested/fork")).is_err());
        }
        assert!(!source.path.join("nested").exists());
        run(&source.path, &["commit", "--allow-empty", "-qm", "next"])?;
        let target = temp.path().join("forks/new");
        assert!(attempt(&target).is_err());
        assert!(!target.parent().unwrap().exists());
        assert_eq!(store.workspaces(&project, false)?.len(), 1);
        Ok(())
    }
}
