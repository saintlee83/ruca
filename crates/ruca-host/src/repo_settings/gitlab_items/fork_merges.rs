use super::{Binding, Grant, Grants, Projects, local};
use crate::shares::Share;
use anyhow::{Result, anyhow, ensure};
use ruca_workspace::Store;
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

pub(super) type Sources = BTreeMap<(PathBuf, u64), Source>;
pub(super) struct Source {
    grant: Grant,
    binding: Binding,
    actor: u64,
}

impl Projects {
    pub async fn for_merges(
        store: &Store,
        targets: &[PathBuf],
        pairs: &[PathBuf],
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        ensure!(
            pairs.len() <= 256 && pairs.len().is_multiple_of(2),
            "Choose up to 128 exact GitLab target/source pairs"
        );
        let mut projects = Self::open(store, targets, credentials, 1).await?;
        for pair in pairs.chunks_exact(2) {
            let target = Share::primary(store, &pair[0])?.path;
            let (target_binding, target_id, _) =
                projects.bindings.get(&target).ok_or_else(|| {
                    anyhow!(
                        "Approve the target with --merge-gitlab-mrs before adding a source fork"
                    )
                })?;
            let mut grants = Grants::open(store, &pair[1..], credentials)?;
            let grant = grants
                .0
                .pop()
                .ok_or_else(|| anyhow!("Select a registered GitLab source fork"))?;
            let mut binding = local(&grant, store)
                .map_err(|_| anyhow!("Select a source checkout with a pinned GitLab account"))?;
            ensure!(
                binding.same_fork_account(target_binding),
                "Select the same named GitLab account on the source and target"
            );
            let (binding, id, actor) = tokio::task::spawn_blocking(move || -> io::Result<_> {
                let id = binding.pin()?;
                let actor = binding.create_actor()?;
                Ok((binding, id, actor))
            })
            .await??;
            ensure!(
                id != *target_id,
                "Choose a different project as the source fork"
            );
            ensure!(
                projects
                    .forks
                    .insert(
                        (target, id),
                        Source {
                            grant,
                            binding,
                            actor
                        }
                    )
                    .is_none(),
                "Duplicate GitLab target/source pair"
            );
        }
        Ok(projects)
    }
    pub(super) fn check_fork(
        &self,
        store: &Store,
        target: &Grant,
        source_id: u64,
        branch: &str,
        head: &str,
        check_target: &dyn Fn() -> io::Result<()>,
    ) -> io::Result<()> {
        let denied = || {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "GitLab source fork is not shared with this target",
            )
        };
        let source = self
            .forks
            .get(&(target.project.path.clone(), source_id))
            .ok_or_else(denied)?;
        let check = || {
            check_target()?;
            if !source
                .binding
                .same(&local(&source.grant, store).map_err(|_| denied())?)
            {
                return Err(denied());
            }
            Ok(())
        };
        source
            .binding
            .verify_fork_revision(source_id, source.actor, branch, head, &check)
    }
}
