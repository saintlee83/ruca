//! Cancellable local Ollama generation. No command overrides, caller-selected
//! service URLs or worktree file reads. The host selects one model per checkout.
use super::{BAD, DENIED, Fault, INVALID, Pinned, ProjectKind, Shares, Store, head_id};
use anyhow::{Result, ensure};
use ruca_workspace::{
    Project,
    git_draft::{self, DraftStream},
    hook_inspection::source::refs::Refs,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

const PROVIDER: Fault = (
    "draft_unavailable",
    "The selected local model did not return a complete draft",
);
const CHANGED: Fault = (
    "draft_changed",
    "The diff changed while the model was drafting",
);
const BUSY: Fault = (
    "draft_busy",
    "Another draft is already running for this workspace",
);
const CANCELLED: Fault = ("draft_canceled", "Draft generation was canceled");
const LIMIT: usize = 256 * 1024;
type Answer = Result<Value, Fault>;

struct Active {
    id: Uuid,
    review: bool,
    cancel: Option<oneshot::Sender<()>>,
}
struct Entry {
    pin: Pinned,
    project: Project,
    epoch: String,
    port: u16,
    model: String,
    active: Mutex<Option<Active>>,
}
pub(crate) struct Grants(Vec<Arc<Entry>>);

impl Grants {
    pub(crate) fn open(
        store: &Store,
        values: &[String],
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        ensure!(
            values.len() <= 96,
            "Select at most 32 worktrees for Git drafts"
        );
        let mut entries = Vec::new();
        for spec in values.chunks_exact(3) {
            let mut shares = Shares::open(store, &[PathBuf::from(&spec[0])])?;
            crate::files::validate_edits(&shares.0, store, credentials)?;
            let share = shares
                .0
                .pop()
                .ok_or_else(|| anyhow::anyhow!("Select an active Git checkout"))?;
            let project = store.get(&share.project)?;
            let port = spec[1].parse::<u16>()?;
            ensure!(
                project.kind == ProjectKind::Git && port != 0 && git_draft::valid_model(&spec[2]),
                "Select a Git checkout, local Ollama port and model"
            );
            ensure!(
                !entries
                    .iter()
                    .any(|e: &Arc<Entry>| e.pin.share.id == share.id),
                "Choose one model per checkout"
            );
            let epoch = store.grant_repo_settings(&project)?;
            entries.push(Arc::new(Entry {
                pin: Pinned::open(share)?,
                project,
                epoch,
                port,
                model: spec[2].clone(),
                active: Mutex::new(None),
            }));
        }
        Ok(Self(entries))
    }
    pub(crate) fn enabled(&self) -> bool {
        !self.0.is_empty()
    }
    fn select(&self, worktree: &str) -> Result<Arc<Entry>, Fault> {
        self.0
            .iter()
            .find(|e| e.pin.share.matches(worktree))
            .cloned()
            .ok_or(DENIED)
    }
    pub(crate) fn cancel(&self, method: &str, params: Value) -> Answer {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Cancel {
            worktree: String,
            generation_id: Uuid,
        }
        let q: Cancel = serde_json::from_value(params).map_err(|_| INVALID)?;
        let entry = self.select(&q.worktree)?;
        let mut current = entry.active.lock().map_err(|_| BAD)?;
        let review = method == "git.cancelGeneratePullRequestFields";
        let canceled = current
            .as_mut()
            .filter(|a| a.id == q.generation_id && a.review == review)
            .and_then(|a| a.cancel.take())
            .is_some_and(|tx| tx.send(()).is_ok());
        Ok(json!({"canceled":canceled}))
    }
}

impl Entry {
    fn patch(&self, store: &Store, base: Option<&str>) -> Result<String, Fault> {
        let _guard = store
            .hold_repo_settings_grant(&self.project, &self.epoch)
            .map_err(|_| DENIED)?
            .ok_or(DENIED)?;
        self.pin.share.active(store)?;
        let repo = self.pin.repository()?;
        let tree = |id| repo.find_commit(id).and_then(|c| c.tree()).map_err(|_| BAD);
        let head = head_id(&repo)?;
        let current = head.map(tree).transpose()?;
        let mut options = git2::DiffOptions::new();
        options.max_size(4 * 1024 * 1024);
        let diff = if let Some(base) = base {
            let full = if base.starts_with("refs/heads/") || base.starts_with("refs/remotes/") {
                base.to_owned()
            } else {
                format!("refs/heads/{base}")
            };
            if base.len() > 1024 || !git2::Reference::is_valid_name(&full) {
                return Err(INVALID);
            }
            let refs = Refs::open(repo.object_format(), self.pin.common_dir()?).map_err(|_| BAD)?;
            let target = refs.target(&full).map_err(|_| BAD)?.ok_or(INVALID)?;
            let merge = repo
                .merge_base(target, head.ok_or(INVALID)?)
                .map_err(|_| BAD)?;
            repo.diff_tree_to_tree(Some(&tree(merge)?), current.as_ref(), Some(&mut options))
        } else {
            let index = super::commit::staged_index(&repo, &self.pin.admin_dir()?)?;
            repo.diff_tree_to_index(current.as_ref(), Some(&index), Some(&mut options))
        }
        .map_err(|_| BAD)?;
        if diff.deltas().len() > 2000 {
            return Err(super::LARGE);
        }
        let mut patch = Vec::new();
        diff.print(git2::DiffFormat::Patch, |_, _, line| {
            if patch.len() + line.content().len() + 1 > LIMIT {
                return false;
            }
            if matches!(line.origin(), '+' | '-' | ' ') {
                patch.push(line.origin() as u8);
            }
            patch.extend_from_slice(line.content());
            true
        })
        .map_err(|_| super::LARGE)?;
        self.pin.share.active(store)?;
        self.pin.repository()?;
        if patch.is_empty() {
            return Err(("draft_empty", "There are no changes for this draft"));
        }
        String::from_utf8(patch).map_err(|_| ("draft_encoding", "The diff must be UTF-8"))
    }
    async fn snapshot(
        self: &Arc<Self>,
        store: &Store,
        base: &Option<String>,
    ) -> Result<String, Fault> {
        let entry = self.clone();
        let store = store.clone();
        let base = base.clone();
        tokio::task::spawn_blocking(move || entry.patch(&store, base.as_deref()))
            .await
            .map_err(|_| BAD)?
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Generate {
    worktree: String,
    base: Option<String>,
    generation_id: Uuid,
    #[serde(default)]
    stream: bool,
}
pub(crate) fn client() -> Result<reqwest::Client, Fault> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|_| PROVIDER)
}

async fn generate(
    entry: &Arc<Entry>,
    store: &Store,
    q: Generate,
    events: &mpsc::Sender<Event>,
) -> Answer {
    let text = entry.snapshot(store, &q.base).await?;
    let body =
        git_draft::request(&entry.model, &text, q.base.is_some(), true).map_err(|_| INVALID)?;
    let mut response = client()?
        .post(format!("http://127.0.0.1:{}/api/generate", entry.port))
        .json(&body)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|_| PROVIDER)?;
    if !response.status().is_success() {
        return Err(PROVIDER);
    }
    let mut stream = DraftStream::default();
    loop {
        let chunk = response.chunk().await.map_err(|_| PROVIDER)?;
        let delta = stream
            .push(chunk.as_deref().unwrap_or(b"\n"))
            .map_err(|_| PROVIDER)?;
        if q.stream && !delta.is_empty() {
            events
                .send(Event::Delta(
                    json!({"generationId":q.generation_id,"delta":delta}),
                ))
                .await
                .map_err(|_| CANCELLED)?;
        }
        if chunk.is_none() {
            break;
        }
    }
    let draft = stream.finish().map_err(|_| PROVIDER)?;
    if entry.snapshot(store, &q.base).await? != text {
        return Err(CHANGED);
    }
    let mut result = json!({"generationId":q.generation_id,"title":draft.title,"body":draft.body});
    if q.base.is_none() {
        let message = if draft.body.is_empty() {
            draft.title
        } else {
            format!("{}\n\n{}", draft.title, draft.body)
        };
        result["message"] = message.into();
    }
    Ok(result)
}

pub(crate) enum Event {
    Delta(Value),
    Finished(Answer),
}
struct Pending {
    request: String,
    receiver: mpsc::Receiver<Event>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.task.abort();
    }
}
struct Lease(Arc<Entry>);
impl Drop for Lease {
    fn drop(&mut self) {
        if let Ok(mut active) = self.0.active.lock() {
            *active = None;
        }
    }
}

#[derive(Default)]
pub(crate) struct Connection(Option<Pending>);
impl Connection {
    pub(crate) fn start_single(
        &mut self,
        id: &str,
        job: impl Future<Output = Answer> + Send + 'static,
    ) -> Result<(), Fault> {
        if self.active() {
            return Err(BUSY);
        }
        let (tx, receiver) = mpsc::channel(1);
        let task = tokio::spawn(async move {
            let _ = tx.send(Event::Finished(job.await)).await;
        });
        self.0 = Some(Pending {
            request: id.to_owned(),
            receiver,
            task,
        });
        Ok(())
    }
    pub(crate) fn active(&self) -> bool {
        self.0.is_some()
    }
    pub(crate) fn start(
        &mut self,
        host: &crate::Host,
        method: &str,
        id: &str,
        params: Value,
    ) -> Result<(), Fault> {
        if self.active() {
            return Err(BUSY);
        }
        let q: Generate = serde_json::from_value(params).map_err(|_| INVALID)?;
        let review = method == "git.generatePullRequestFields";
        if review != q.base.is_some() {
            return Err(INVALID);
        }
        let entry = host.drafts.select(&q.worktree)?;
        let (cancel, stop) = oneshot::channel();
        {
            let mut active = entry.active.lock().map_err(|_| BAD)?;
            if active.is_some() {
                return Err(BUSY);
            }
            *active = Some(Active {
                id: q.generation_id,
                review,
                cancel: Some(cancel),
            });
        }
        let lease = Lease(entry);
        let store = host.store.clone();
        let (tx, receiver) = mpsc::channel(8);
        let task = tokio::spawn(async move {
            let result = tokio::select! {
                biased;
                _=stop=>Err(CANCELLED),
                answer=generate(&lease.0,&store,q,&tx)=>answer,
            };
            drop(lease);
            let _ = tx.send(Event::Finished(result)).await;
        });
        self.0 = Some(Pending {
            request: id.to_owned(),
            receiver,
            task,
        });
        Ok(())
    }
    pub(crate) async fn next(&mut self) -> (String, Event) {
        let pending = self.0.as_mut().expect("active draft");
        let event = pending
            .receiver
            .recv()
            .await
            .unwrap_or(Event::Finished(Err(PROVIDER)));
        let id = pending.request.clone();
        if matches!(event, Event::Finished(_)) {
            self.0 = None;
        }
        (id, event)
    }
}

impl Grants {
    pub(crate) async fn models(&self, store: &Store, p: Value) -> Answer {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Request {
            worktree: String,
            agent_id: String,
        }
        let q: Request = serde_json::from_value(p).map_err(|_| INVALID)?;
        if q.agent_id != "ollama" {
            return Err(INVALID);
        }
        let entry = self.select(&q.worktree)?;
        let store = store.clone();
        tokio::task::spawn_blocking(move || {
            let active = || {
                if !store
                    .repo_settings_grant_active(&entry.project, &entry.epoch)
                    .map_err(|_| DENIED)?
                {
                    return Err(DENIED);
                }
                entry.pin.share.active(&store)?;
                entry.pin.repository()?;
                Ok(())
            };
            active()?;
            let models = git_draft::models(entry.port).map_err(|_| PROVIDER)?;
            active()?;
            let approved = models
                .into_iter()
                .filter(|m| m == &entry.model)
                .collect::<Vec<_>>();
            Ok(json!({"models":approved}))
        })
        .await
        .map_err(|_| BAD)?
    }
}
