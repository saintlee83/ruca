//! Execution is granted per (bot, chat, unstarted run), independently of board access.
use super::{BotOptions, ChatStore, Pinned, Shares, UNAVAILABLE, Uuid};
use crate::{executable::Executable, worktree_ps::Grant};
use anyhow::{Context, Result, ensure};
use ruca_sessions::chat::bots::resend::Review;
use ruca_workspace::{ProjectKind, Store, lineage::Checkout};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
    sync::{Arc, OnceLock},
    time::Duration,
};
use tokio::{runtime::Handle, sync::watch};

type Run = (Uuid, Uuid, Uuid);

/// A single lazy timer per grant set. No dedicated thread waits between
/// samples. A send racing the last poll remains queued on the watch channel.
#[derive(Default)]
struct Sampler(OnceLock<watch::Sender<()>>);

impl Sampler {
    fn launched(
        &self,
        runtime: &Handle,
        sample: impl Fn() -> Option<Duration> + Send + Sync + 'static,
    ) {
        let wake = self.0.get_or_init(|| {
            let (tx, mut rx) = watch::channel(());
            let sample = Arc::new(sample);
            runtime.spawn(async move {
                let mut delay = None;
                loop {
                    if let Some(wait) = delay {
                        tokio::select! {
                            changed=rx.changed()=>if changed.is_err(){return},
                            _=tokio::time::sleep(wait)=>{},
                        }
                    } else if rx.changed().await.is_err() {
                        return;
                    }
                    let tick = sample.clone();
                    delay = tokio::task::spawn_blocking(move || tick())
                        .await
                        .unwrap_or(None);
                }
            });
            tx
        });
        wake.send_replace(());
    }
}

pub(super) struct Access {
    catalog: Store,
    reviews: BTreeMap<Run, Review>,
    targets: Vec<(Grant, Option<Checkout>)>,
    worker: Executable,
    sampler: Sampler,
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
            sampler: Sampler::default(),
        }))
    }

    pub(super) fn contains(&self, key: Run) -> bool {
        self.reviews.contains_key(&key)
    }

    pub(super) fn send(
        &self,
        chats: &ChatStore,
        store: &Arc<Pinned>,
        key: Run,
    ) -> io::Result<Uuid> {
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
        let runtime = Handle::try_current().map_err(io::Error::other)?;
        let id = chats.send_bot_run_again(review, worker)?;
        // Grant teardown closes the channel and releases the pinned store.
        // Hold no strong reference while asleep, or while queued for a worker.
        let owner = Arc::downgrade(store);
        self.sampler.launched(&runtime, move || {
            let owner = owner.upgrade()?;
            let chats = owner.lock(UNAVAILABLE).ok()?;
            // Keep a pending pressure transition retryable across SQLite contention.
            chats
                .poll_scheduler_pressure()
                .unwrap_or(Some(Duration::from_secs(1)))
        });
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::{sync::mpsc, time::timeout};

    #[tokio::test]
    async fn retry_pressure_samples_without_another_send_and_parks_until_rearmed() {
        let sampler = Sampler::default();
        assert!(sampler.0.get().is_none());
        let (tx, mut seen) = mpsc::unbounded_channel();
        let count = AtomicUsize::new(0);
        let runtime = Handle::current();
        sampler.launched(&runtime, move || {
            let n = count.fetch_add(1, Ordering::SeqCst);
            let _ = tx.send(n);
            (n != 2).then_some(if n > 2 {
                Duration::from_secs(60)
            } else {
                Duration::from_millis(5)
            })
        });
        let max = Duration::from_secs(3);
        for n in 0..3 {
            assert_eq!(timeout(max, seen.recv()).await.unwrap(), Some(n));
        }
        assert!(
            timeout(Duration::from_millis(40), seen.recv())
                .await
                .is_err()
        );
        sampler.launched(&runtime, || panic!("must reuse the same lease monitor"));
        assert_eq!(timeout(max, seen.recv()).await.unwrap(), Some(3));
        // The waiter must release its callback on owner teardown without
        // waiting a full sampling interval or launching another check.
        drop(sampler);
        assert_eq!(timeout(max, seen.recv()).await.unwrap(), None);
    }

    #[tokio::test]
    async fn retry_arriving_during_the_final_sample_is_not_lost_or_polled_concurrently() {
        let sampler = Sampler::default();
        let (tx, mut seen) = mpsc::unbounded_channel();
        let (done, wait) = std::sync::mpsc::channel();
        let wait = std::sync::Mutex::new(wait);
        let count = AtomicUsize::new(0);
        let max = Duration::from_secs(3);
        let runtime = Handle::current();
        sampler.launched(&runtime, move || {
            let n = count.fetch_add(1, Ordering::SeqCst);
            let _ = tx.send(n);
            if n == 0 {
                wait.lock().unwrap().recv_timeout(max).unwrap();
            }
            None
        });
        assert_eq!(timeout(max, seen.recv()).await.unwrap(), Some(0));
        for _ in 0..8 {
            sampler.launched(&runtime, || panic!("duplicate sampler"));
        }
        assert!(
            timeout(Duration::from_millis(40), seen.recv())
                .await
                .is_err()
        );
        done.send(()).unwrap();
        assert_eq!(timeout(max, seen.recv()).await.unwrap(), Some(1));
        drop(sampler);
        assert_eq!(timeout(max, seen.recv()).await.unwrap(), None);
    }
}
