//! Execution is granted per (bot, chat, unstarted run), independently of board access.
use super::{BotOptions, ChatStore, Shares, Uuid};
use crate::{executable::Executable, worktree_ps::Grant};
use anyhow::{Context, Result, ensure};
use ruca_sessions::chat::bots::resend::Review;
use ruca_workspace::{ProjectKind, Store, lineage::Checkout};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
};

type Run = (Uuid, Uuid, Uuid);

pub(super) struct Access {
    catalog: Store,
    reviews: BTreeMap<Run, Review>,
    targets: Vec<(Grant, Option<Checkout>)>,
    worker: Executable,
}

impl Access {
    pub(super) fn open(
        catalog: &Store,
        chats: &ChatStore,
        options: &BotOptions,
        credentials: &[Option<&Path>],
        writes: [&Shares; 4],
    ) -> Result<Option<Self>> {
        if options.send_bot_run_again.is_empty() {
            return Ok(None);
        }
        let path = options
            .bot_run_worker
            .as_ref()
            .context("Select an installed ruca-session")?;
        let mut reviews = BTreeMap::new();
        let mut roots = BTreeSet::new();
        for spec in options.send_bot_run_again.chunks_exact(3) {
            let key = (spec[0], spec[1], spec[2]);
            let review = chats.review_bot_run(key.0, key.1, key.2)?;
            roots.insert(review.directory().to_owned());
            ensure!(
                reviews.insert(key, review).is_none(),
                "Select each unstarted run once"
            );
        }
        let worker = Executable::open(path, roots.iter().map(|p| p.as_path()), writes)?;
        let targets = Grant::capture(
            catalog,
            &roots.into_iter().collect::<Vec<_>>(),
            credentials,
            true,
        )?
        .into_iter()
        .map(|scope| {
            let checkout = (scope.project.kind == ProjectKind::Git)
                .then(|| Checkout::read(&scope.project.path, &scope.share.path))
                .transpose()?;
            Ok((scope, checkout))
        })
        .collect::<io::Result<Vec<_>>>()?;
        Ok(Some(Self {
            catalog: catalog.clone(),
            reviews,
            targets,
            worker,
        }))
    }

    pub(super) fn contains(&self, key: Run) -> bool {
        self.reviews.contains_key(&key)
    }

    pub(super) fn send(&self, chats: &ChatStore, key: Run) -> io::Result<Uuid> {
        let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
        let review = self.reviews.get(&key).ok_or_else(denied)?;
        let (scope, checkout) = self
            .targets
            .iter()
            .find(|(g, _)| g.share.session_cwd == review.directory())
            .ok_or_else(denied)?;
        let _guard = scope
            .hold_registration(&self.catalog)
            .map_err(|_| denied())?;
        scope.active(&self.catalog).map_err(|_| denied())?;
        if let Some(expected) = checkout
            && !Checkout::read(&scope.project.path, &scope.share.path).is_ok_and(|c| &c == expected)
        {
            return Err(denied());
        }
        let worker = self.worker.check().map_err(|_| denied())?;
        chats.send_bot_run_again(review, worker)
    }
}
