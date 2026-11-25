use super::*;
use ruca_workspace::index::stack::batch::{branch::BranchIdentity, single::Hints};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Params {
    repo: String,
    branch: String,
    current_head_oid: Option<String>,
    force: Option<bool>,
    user_refresh: Option<bool>,
    report_read_outcome: Option<bool>,
    admission_tier: Option<String>,
    active: Option<bool>,
    #[serde(rename = "linkedGitHubPR")]
    gh: Option<u64>,
    #[serde(rename = "fallbackGitHubPR")]
    fallback: Option<u64>,
    #[serde(rename = "linkedGitLabMR")]
    gl: Option<u64>,
    #[serde(rename = "linkedBitbucketPR")]
    bb: Option<u64>,
    #[serde(rename = "linkedAzureDevOpsPR")]
    az: Option<u64>,
    #[serde(rename = "linkedGiteaPR")]
    gitea: Option<u64>,
}
#[derive(Hash, Eq, PartialEq, Clone)]
struct Key {
    branch: String,
    oid: String,
    repo_id: RepoId,
    target_id: RepoId,
    linked: Option<u64>,
    fallback: Option<u64>,
}
struct Entry {
    at: Instant,
    active: bool,
    review: Value,
}
type Slot = Arc<Mutex<Option<Entry>>>;
#[derive(Default)]
pub(super) struct Cache {
    generation: std::sync::atomic::AtomicU64,
    entries: Mutex<HashMap<Key, Slot>>,
}
const BUSY: Fault = ("hosted_review_busy", "Hosted review lookups are busy");
const FAILED: Fault = (
    "hosted_review_unavailable",
    "The selected provider could not verify the branch review",
);
impl Cache {
    fn slot(&self, key: Key) -> Result<Slot, Fault> {
        let mut entries = self.entries.lock().map_err(|_| BUSY)?;
        if let Some(found) = entries.get(&key) {
            return Ok(found.clone());
        }
        if entries.len() >= 64 {
            let stale = entries
                .iter()
                .filter(|(_, s)| Arc::strong_count(s) == 1)
                .min_by_key(|(_, s)| s.try_lock().ok().and_then(|r| r.as_ref().map(|e| e.at)))
                .map(|(k, _)| k.clone())
                .ok_or(BUSY)?;
            entries.remove(&stale);
        }
        let slot = Arc::new(Mutex::new(None));
        entries.insert(key, slot.clone());
        Ok(slot)
    }
    fn clear(&self) {
        self.generation
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        if let Ok(mut entries) = self.entries.lock() {
            entries.clear()
        }
    }
}
fn branch_oid(t: &Target, repo: &Repository, name: &str) -> Result<String, Fault> {
    let refs = Refs::open(repo.object_format(), t.pin.common_dir()?).map_err(|_| DENIED)?;
    if name == "HEAD" {
        return ref_file(&t.pin.admin_dir()?, "HEAD", 2048)
            .map_err(|_| DENIED)?
            .and_then(|s| refs.oid(s.trim()))
            .map(|v| v.to_string())
            .ok_or(DENIED);
    }
    refs.read(&format!("refs/heads/{name}"))
        .map_err(|_| DENIED)?
        .and_then(|s| refs.oid(&s))
        .map(|v| v.to_string())
        .ok_or(DENIED)
}
impl Grants {
    pub(crate) fn after_create(&self, params: &Value, answer: &Value) {
        if answer["ok"] == true
            || answer.get("createdReview").is_some()
            || answer.get("existingReview").is_some()
            || answer["code"] == "unknown_completion"
        {
            self.invalidate_project(params);
        }
    }
    pub(crate) fn invalidate_project(&self, params: &Value) {
        let Some(selector) = params["repo"].as_str() else {
            return;
        };
        let mut changed = self.0.iter().filter(|t| repo_matches(&t.project, selector));
        let Some(project) = changed.next() else {
            return;
        };
        if changed.next().is_some() {
            return;
        }
        for t in &self.0 {
            if std::ptr::eq(t, project)
                || t.auth.same_named_account(&project.auth)
                    && t.branch_cache
                        .entries
                        .lock()
                        .is_ok_and(|map| map.keys().any(|k| k.target_id == project.remote_id))
            {
                t.branch_cache.clear();
            }
        }
    }
    fn review_base<'a>(
        &'a self,
        store: &Store,
        source: &'a Target,
        repo: &Repository,
    ) -> Result<&'a Target, Fault> {
        let Some(url) =
            crate::git_inspection::source_links::direct_upstream(repo, &source.pin.common_dir()?)?
        else {
            return Ok(source);
        };
        let Ok(candidate) = Grant::for_reviews(store, &source.project, &url, false) else {
            return Ok(source);
        };
        if candidate.same(&source.auth) || !candidate.same_named_account(&source.auth) {
            return Ok(source);
        }
        let mut found = self.0.iter().filter(|t| candidate.same(&t.auth));
        let Some(target) = found.next() else {
            return Ok(source);
        };
        if found.next().is_some() {
            return Err(DENIED);
        }
        target.actual(store)?;
        Ok(target)
    }
    pub(crate) fn for_branch(
        &self,
        store: &Store,
        v: &Value,
        max_age: u64,
    ) -> Result<Value, Fault> {
        if !self.enabled() {
            return Err(DENIED);
        }
        let p: Params = serde_json::from_value(v.clone()).map_err(|_| INVALID)?;
        if p.repo.len() > 4096
            || p.admission_tier
                .as_deref()
                .is_some_and(|v| !matches!(v, "interactive" | "status" | "background"))
            || [p.gh, p.fallback, p.gl, p.bb, p.az, p.gitea]
                .into_iter()
                .flatten()
                .any(|n| !(1..=9_007_199_254_740_991).contains(&n))
        {
            return Err(INVALID);
        }
        let name = if p.branch == "HEAD" {
            p.branch.clone()
        } else {
            normalized(&p.branch, false)?
        };
        let source = self.target(&p.repo, None)?;
        let repo = source.actual(store)?;
        let oid = branch_oid(source, &repo, &name)?;
        if p.current_head_oid
            .as_deref()
            .is_some_and(|v| !v.eq_ignore_ascii_case(&oid))
        {
            return Err((
                "branch_changed",
                "The selected local branch has a different tip",
            ));
        }
        let target = self.review_base(store, source, &repo)?;
        let cross = !std::ptr::eq(target, source);
        let hints = if source.auth.provider() == "github" {
            Hints {
                linked: p.gh,
                fallback: p.fallback.filter(|_| p.gh.is_none()),
            }
        } else {
            Hints {
                linked: match source.auth.provider() {
                    "azure-devops" => p.az,
                    "gitea" => p.gitea,
                    "bitbucket" => p.bb,
                    _ => p.gl,
                },
                fallback: None,
            }
        };
        let deadline = Instant::now() + Duration::from_secs(85);
        let generation = source
            .branch_cache
            .generation
            .load(std::sync::atomic::Ordering::Acquire);
        let check = || -> Result<(), Fault> {
            if Instant::now() >= deadline {
                return Err(FAILED);
            }
            if source
                .branch_cache
                .generation
                .load(std::sync::atomic::Ordering::Acquire)
                != generation
            {
                return Err((
                    "hosted_review_changed",
                    "The host changed a hosted review during this lookup",
                ));
            }
            let current = source.actual(store)?;
            if branch_oid(source, &current, &name)? != oid
                || !std::ptr::eq(self.review_base(store, source, &current)?, target)
            {
                return Err(DENIED);
            }
            Ok(())
        };
        let key = Key {
            branch: name.clone(),
            oid: oid.clone(),
            repo_id: source.remote_id,
            target_id: target.remote_id,
            linked: hints.linked,
            fallback: hints.fallback,
        };
        let started = Instant::now();
        let slot = source.branch_cache.slot(key)?;
        let mut entry = loop {
            match slot.try_lock() {
                Ok(lock) => break lock,
                Err(std::sync::TryLockError::WouldBlock) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20))
                }
                Err(_) => return Err(BUSY),
            }
        };
        check()?;
        let active = p.active == Some(true);
        let manual = p.user_refresh == Some(true);
        // Membership must still be visible to this account even on a locally cached fork result.
        check()?;
        if cross
            && source
                .auth
                .direct_parent(source.remote_id)
                .map_err(|_| FAILED)?
                != Some(target.remote_id)
        {
            return Err(DENIED);
        }
        let wrap = |review: Value, kind: &str| {
            if p.report_read_outcome == Some(true) {
                json!({"review":review,"readOutcome":kind})
            } else {
                review
            }
        };
        if !manual && let Some(last) = entry.as_ref() {
            let max = max_age.min(if last.review.is_null() && !active {
                900
            } else {
                60
            });
            let joined = last.at >= started;
            if joined
                || p.force != Some(true)
                    && !(active && !last.active && last.review.is_null())
                    && last.at.elapsed() < Duration::from_secs(max)
            {
                check()?;
                if target.auth.repository_id().map_err(|_| FAILED)? != target.remote_id {
                    return Err(DENIED);
                }
                check()?;
                return Ok(wrap(last.review.clone(), "cached"));
            }
        }
        let b = BranchIdentity {
            source: &source.auth,
            source_id: source.remote_id,
            target_id: target.remote_id,
            name: &name,
            oid: &oid,
            deadline,
        };
        let review = target.auth.branch_review(&b, &hints).map_err(|_| FAILED)?;
        check()?;
        if cross
            && source
                .auth
                .direct_parent(source.remote_id)
                .map_err(|_| FAILED)?
                != Some(target.remote_id)
        {
            return Err(DENIED);
        }
        check()?;
        if target.auth.repository_id().map_err(|_| FAILED)? != target.remote_id {
            return Err(DENIED);
        }
        check()?;
        *entry = Some(Entry {
            at: Instant::now(),
            active,
            review: review.clone(),
        });
        Ok(wrap(review, "provider"))
    }
}
