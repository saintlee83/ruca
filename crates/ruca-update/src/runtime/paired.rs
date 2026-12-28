//! One reviewed transition for a private backend installation. The host
//! selects the local signed feed and key. A client can only echo a review.
use super::*;
use ring::digest::{SHA256, digest};
use tempfile::TempDir;

#[derive(Clone, Copy, Eq, PartialEq, clap::ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Operation {
    Install,
    Update,
    Recover,
    Rollback,
}

struct Offer {
    manifest: PathBuf,
    key: PathBuf,
    record: Value,
}
impl Offer {
    fn read(manifest: &Path, key: &Path) -> Result<(Update, Value)> {
        ensure!(
            manifest.is_absolute() && key.is_absolute(),
            "Select absolute local release and publisher files"
        );
        regular(manifest)?;
        regular(key)?;
        let update = Update::check_runtime(
            manifest
                .to_str()
                .context("Expected a local UTF-8 feed path")?,
            key,
        )?;
        let record = json!({"version":update.version,"publisherSha256":update.publisher,"artifact":update.artifact,"platform":crate::target()});
        Ok((update, record))
    }
    fn checked(&self) -> Result<Update> {
        let (update, record) = Self::read(&self.manifest, &self.key)?;
        ensure!(record == self.record, "The approved release changed");
        Ok(update)
    }
}
fn fingerprint(value: &impl Serialize) -> Result<String> {
    Ok(hex::encode(digest(&SHA256, &serde_json::to_vec(value)?)))
}
fn revision(s: &Option<State>) -> Result<String> {
    fingerprint(s)
}

pub struct Review {
    root: PathBuf,
    initial: String,
    approval: String,
    operation: Option<Operation>,
    offer: Option<Offer>,
    staged: Option<TempDir>,
    completed: Option<String>,
}

impl Review {
    pub fn capture(
        runtime: &Runtime,
        operation: Option<Operation>,
        feed: Option<(PathBuf, PathBuf)>,
    ) -> Result<Self> {
        let state = runtime.state()?;
        let offer = feed
            .map(|(manifest, key)| -> Result<Offer> {
                let (update, record) = Offer::read(&manifest, &key)?;
                let release = Runtime::release(&update)?;
                if let Some(s) = &state {
                    ensure!(
                        s.publisher == update.publisher,
                        "Choose the installed runtime's publisher"
                    );
                    match operation {
                        Some(Operation::Recover) => ensure!(
                            release == s.active.release,
                            "Recovery must use the selected signed release"
                        ),
                        Some(Operation::Update) => {
                            ensure!(
                                release.version.cmp_precedence(&s.active.release.version)
                                    == Ordering::Greater
                                    && (release.version.cmp_precedence(&s.highest.version)
                                        == Ordering::Greater
                                        || release == s.highest),
                                "Choose a newer signed release for this installation"
                            );
                        }
                        _ => (),
                    }
                }
                Ok(Offer {
                    manifest,
                    key,
                    record,
                })
            })
            .transpose()?;
        match operation {
            Some(Operation::Install) => ensure!(
                state.is_none() && offer.is_some(),
                "Select an uninstalled root and a signed release"
            ),
            Some(Operation::Update | Operation::Recover) => ensure!(
                state.is_some() && offer.is_some(),
                "Select an installed runtime and a signed release"
            ),
            Some(Operation::Rollback) => {
                ensure!(
                    offer.is_none(),
                    "Rollback uses the recorded previous installation"
                );
                let prior = state
                    .as_ref()
                    .and_then(|s| s.previous.as_ref())
                    .context("No previous version to roll back to")?;
                runtime.verify(prior)?;
            }
            None => (),
        }
        let initial = revision(&state)?;
        let approval = fingerprint(&(
            Uuid::new_v4(),
            &initial,
            operation,
            offer.as_ref().map(|v| &v.record),
        ))?;
        Ok(Self {
            root: runtime.root.clone(),
            initial,
            approval,
            operation,
            offer,
            staged: None,
            completed: None,
        })
    }
    fn active(&self, runtime: &Runtime) -> Result<Option<State>> {
        ensure!(
            runtime.root == self.root,
            "The managed installation changed"
        );
        runtime.state()
    }
    pub fn status(&self, runtime: &Runtime) -> Result<Value> {
        let state = self.active(runtime)?;
        let current = revision(&state)?;
        let mut result = if let Some(s) = state {
            let valid = |s: &str| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit());
            ensure!(
                valid(&s.publisher) && valid(&s.active.release.archive_sha256),
                "Invalid local receipt"
            );
            let mut view = runtime.view(&s, runtime.verify(&s.active).is_ok());
            view.as_object_mut().unwrap().remove("activeDirectory");
            view["installed"] = true.into();
            view
        } else {
            json!({"installed":false})
        };
        result["approvedOperation"] = json!(self.operation);
        result["approval"] = self.approval.clone().into();
        result["stale"] = json!(self.completed.as_ref().unwrap_or(&self.initial) != &current);
        result["completed"] = self.completed.is_some().into();
        result["restartRequested"] = false.into();
        Ok(result)
    }
    pub fn offered(&self) -> bool {
        self.offer.is_some()
    }
    /// Only the lifetime of the temporary copy is relevant to a host restart.
    pub fn has_staged_copy(&self) -> bool {
        self.staged.is_some()
    }
    pub fn permits(&self, op: Operation) -> bool {
        self.operation == Some(op)
    }
    pub fn check(&self, runtime: &Runtime) -> Result<Value> {
        self.offer
            .as_ref()
            .context("No offered release")?
            .checked()?;
        self.progress(runtime)
    }
    pub fn progress(&self, runtime: &Runtime) -> Result<Value> {
        let state = self.active(runtime)?;
        let current = revision(&state)?;
        Ok(json!({"approval":self.approval,"operation":self.operation,
            "release":self.offer.as_ref().map(|v|&v.record),
            "staged":self.staged.is_some(),"completed":self.completed.is_some(),
            "stale":self.completed.as_ref().unwrap_or(&self.initial)!=&current}))
    }
    fn ready(&self, runtime: &Runtime, approval: &str) -> Result<bool> {
        ensure!(approval == self.approval, "Read the host approval again");
        let current = revision(&self.active(runtime)?)?;
        ensure!(
            self.completed.as_ref().unwrap_or(&self.initial) == &current,
            "Owner changed the selection"
        );
        Ok(self.completed.is_some())
    }
    pub fn stage(&mut self, runtime: &Runtime, approval: &str) -> Result<Value> {
        ensure!(
            !self.ready(runtime, approval)?,
            "Selection already completed"
        );
        let source = self.offer.as_ref().context("No approved source")?;
        let update = source.checked()?;
        if let Some(stage) = &self.staged {
            let file = stage.path().join(&update.artifact.file);
            regular(&file)?;
            let description = crate::describe(&file)?;
            ensure!(
                description.size == update.artifact.size
                    && description
                        .sha256
                        .eq_ignore_ascii_case(&update.artifact.sha256),
                "Staged release needs a new review"
            );
        } else {
            let archive = source.manifest.with_file_name(&update.artifact.file);
            regular(&archive)?;
            let dir = tempdir_in(&runtime.root)?;
            update.download_verified(dir.path(), &Download::default())?;
            self.staged = Some(dir);
        }
        self.progress(runtime)
    }
    pub fn apply(&mut self, runtime: &Runtime, op: Operation, approval: &str) -> Result<Value> {
        ensure!(self.permits(op), "Operation not approved");
        if self.ready(runtime, approval)? {
            return self.status(runtime);
        }
        if op == Operation::Rollback {
            runtime.rollback()?;
        } else {
            let source = self.offer.as_ref().context("No approved source")?;
            let mut update = source.checked()?;
            if let Some(dir) = &self.staged {
                regular(&dir.path().join(&update.artifact.file))?;
                // Source::Local resolves the verified archive beside the
                // manifest. Runtime::stage rechecks the exact bytes again.
                update.source = crate::Source::Local(dir.path().join("manifest.json"));
            } else {
                regular(&source.manifest.with_file_name(&update.artifact.file))?;
            }
            match op {
                Operation::Install => runtime.install(&update)?,
                Operation::Update => runtime.update(&update)?,
                Operation::Recover => runtime.recover(&update)?,
                Operation::Rollback => unreachable!(),
            };
        }
        self.completed = Some(revision(&runtime.state()?)?);
        self.staged = None;
        self.status(runtime)
    }
}
