//! One recent full review per grant set. A snapshot is only evidence for
//! display. The archive runner continues to evaluate its own current policy.
use super::{BAD, BUSY, CHANGED, Choice, DENIED, Fault, Grants, Root, Scan, Store, Value};
use crate::files;
use ruca_workspace::Workspace;
use same_file::Handle;
use std::{
    path::PathBuf,
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};

const TTL: Duration = Duration::from_secs(300);
type Observed = (Workspace, bool, Vec<PathBuf>);

fn current(choice: &Choice, store: &Store) -> Result<Observed, Fault> {
    let _guard = choice
        .registration
        .as_deref()
        .map(|generation| {
            store
                .hold_repo_settings_grant(&choice.project, generation)
                .map_err(|_| DENIED)?
                .ok_or(DENIED)
        })
        .transpose()?;
    files::check_root(choice.share())?;
    let current = choice.current(store)?;
    if let Root::Git(pin) = &choice.root {
        // Even when Git evidence is skipped, a replaced administrative
        // directory cannot inherit the previous checkout's scan.
        pin.repository()?;
    }
    Ok(current)
}

pub(super) struct Scope {
    catalog: Handle,
    revision: u64,
    choices: Vec<(usize, Observed)>,
}

impl Scope {
    pub(super) fn len(&self) -> usize {
        self.choices.len()
    }
    pub(super) fn capture(
        store: &Store,
        choices: &[&Choice],
        revision: u64,
        catalog: &Handle,
        job: &super::Job,
    ) -> Result<Self, Fault> {
        let choices = choices
            .iter()
            .map(|choice| {
                job.check()?;
                Ok((choice.ordinal, current(choice, store)?))
            })
            .collect::<Result<_, Fault>>()?;
        let catalog = Handle::from_file(catalog.as_file().try_clone().map_err(|_| BAD)?)
            .map_err(|_| DENIED)?;
        Ok(Self {
            catalog,
            revision,
            choices,
        })
    }
    pub(super) fn verify(&self, grants: &Grants, store: &Store) -> Result<(), Fault> {
        if self.choices.is_empty() {
            for choice in &grants.list {
                current(choice, store)?;
            }
        }
        for (index, observed) in &self.choices {
            if &current(&grants.list[*index], store)? != observed {
                return Err(CHANGED);
            }
        }
        if grants.report_revision.load(Ordering::SeqCst) != self.revision
            || Handle::from_file(store.catalog_snapshot().map_err(|_| DENIED)?)
                .map_err(|_| DENIED)?
                != self.catalog
        {
            return Err(CHANGED);
        }
        Ok(())
    }
}

pub(super) struct Saved {
    since: Instant,
    scope: Arc<Scope>,
    scan: Scan,
    result: Arc<Value>,
}

impl Saved {
    pub(super) fn new(scope: Arc<Scope>, scan: Scan, result: Arc<Value>) -> Self {
        Self {
            since: Instant::now(),
            scope,
            scan,
            result,
        }
    }

    fn fresh(&self, grants: &Grants, store: &Store) -> Result<bool, Fault> {
        self.scope.verify(grants, store)?;
        if self.since.elapsed() >= TTL {
            return Ok(false);
        }
        // Editing a file in place need not touch the root's timestamp.
        // Likewise, PTYs and agent turns change without a catalog mutation.
        let mut fresh = grants.review(store, false, &self.scan.params()?)?;
        self.scope.verify(grants, store)?;
        Ok(self.since.elapsed() < TTL && equivalent(&self.result, &mut fresh))
    }
}

fn equivalent(saved: &Value, current: &mut Value) -> bool {
    current["scannedAt"] = saved["scannedAt"].clone();
    if let Some(rows) = current["candidates"].as_array_mut() {
        for (index, row) in rows.iter_mut().enumerate() {
            let before = &saved["candidates"][index]["git"]["checkedAt"];
            if row["git"]["checkedAt"].is_u64() && before.is_u64() {
                row["git"]["checkedAt"] = before.clone();
            }
        }
    }
    *current == *saved
}

impl Grants {
    pub(super) fn cached(&self, store: &Store) -> Result<Value, Fault> {
        let _slot = self.slot.try_lock().map_err(|_| BUSY)?;
        // Take the old entry out first so failed or interrupted rechecks
        // cannot let a later request reuse evidence already found stale.
        let saved = {
            let mut state = self.scans.lock().map_err(|_| BAD)?;
            if state.active.is_some() {
                return Err(BUSY);
            }
            state.cached.take()
        };
        let Some(saved) = saved else {
            for choice in &self.list {
                current(choice, store)?;
            }
            return Ok(Value::Null);
        };
        match saved.fresh(self, store) {
            Ok(false) | Err(("cleanup_changed", _)) => Ok(Value::Null),
            Ok(true) => {
                let result = saved.result.as_ref().clone();
                self.scans.lock().map_err(|_| BAD)?.cached = Some(saved);
                Ok(result)
            }
            Err(fault) => Err(fault),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cleanup_cache_ignores_only_observation_timestamps() {
        let before = json!({"scannedAt":1,"candidates":[{"git":{"checkedAt":1,"clean":true},
            "localContext":{"terminalTabCount":0},"lastActivityAt":20}],"errors":[]});
        let mut after = before.clone();
        after["scannedAt"] = 3.into();
        after["candidates"][0]["git"]["checkedAt"] = 3.into();
        assert!(equivalent(&before, &mut after));
        for path in [
            "/candidates/0/git/clean",
            "/candidates/0/git/checkedAt",
            "/candidates/0/localContext/terminalTabCount",
            "/candidates/0/lastActivityAt",
            "/errors",
        ] {
            let mut changed = before.clone();
            *changed.pointer_mut(path).unwrap() = Value::Null;
            assert!(!equivalent(&before, &mut changed), "{path}");
        }
    }
}
