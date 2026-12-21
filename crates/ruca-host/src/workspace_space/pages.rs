//! A bounded cache of stripped summaries plus short-lived independent page cursors.
use super::{Answer, Fault, INVALID, UNAVAILABLE};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::Arc,
    time::{Duration, Instant},
};
use uuid::Uuid;

const PAGE_ROWS: usize = 8;
const MAX_BYTES: usize = 512 * 1024;
const MAX_READERS: usize = 16;
const CURSOR_TTL: Duration = Duration::from_secs(120);
const CACHE_TTL: Duration = Duration::from_secs(300);
const EXPIRED: Fault = (
    "workspace_space_page_expired",
    "Start again without an analysis ID to read the latest summary",
);

#[derive(Default)]
pub(super) struct Pages {
    latest: Option<(Instant, Arc<Value>)>,
    readers: VecDeque<(String, Instant, Arc<Value>)>,
}

fn offset(p: &Value, key: &str) -> Result<usize, Fault> {
    match p.get(key) {
        None => Ok(0),
        Some(v) => v
            .as_u64()
            .filter(|n| *n <= 9_007_199_254_740_991)
            .map(|n| usize::try_from(n).unwrap_or(usize::MAX))
            .ok_or(INVALID),
    }
}

impl Pages {
    fn retain(&mut self, id: String, snapshot: Arc<Value>) {
        if self.readers.len() == MAX_READERS {
            self.readers.pop_front();
        }
        self.readers.push_back((id, Instant::now(), snapshot));
    }
    // Large live results keep their full directory rows under a short-lived
    // cursor. The independent cached summary never receives those names.
    pub(super) fn stream_result(&mut self, analysis: Arc<Value>) -> Answer {
        let bytes = serde_json::to_vec(analysis.as_ref())
            .map_err(|_| UNAVAILABLE)?
            .len();
        if bytes + 256 <= MAX_BYTES {
            return Ok(json!({"kind":"result","result":{"ok":true,"analysis":analysis.as_ref()}}));
        }
        self.expire();
        let id = Uuid::new_v4().to_string();
        self.retain(id.clone(), analysis);
        Ok(json!({"kind":"result-ready","analysisId":id}))
    }
    pub(super) fn publish(&mut self, analysis: &Value) {
        // Cached pages contain no file names. Other already represents the
        // omitted entries, so never count that synthetic row twice.
        let mut value = analysis.clone();
        for row in value["worktrees"].as_array_mut().unwrap() {
            let mut count = row["omittedTopLevelItemCount"].as_u64().unwrap();
            let mut bytes = row["omittedTopLevelSizeBytes"].as_u64().unwrap();
            for item in row["topLevelItems"].as_array_mut().unwrap().drain(..) {
                if item["path"] != "" {
                    count += 1;
                    bytes += item["sizeBytes"].as_u64().unwrap();
                }
            }
            row["omittedTopLevelItemCount"] = count.into();
            row["omittedTopLevelSizeBytes"] = bytes.into();
        }
        self.latest = Some((Instant::now(), Arc::new(value)));
    }
    fn expire(&mut self) {
        if self
            .latest
            .as_ref()
            .is_some_and(|(t, _)| t.elapsed() >= CACHE_TTL)
        {
            self.latest = None
        }
        self.readers
            .retain(|(_, time, _)| time.elapsed() < CURSOR_TTL);
    }
    pub(super) fn cached(&mut self) -> Value {
        self.expire();
        self.latest
            .as_ref()
            .map_or(Value::Null, |(_, snapshot)| snapshot.as_ref().clone())
    }
    pub(super) fn page(&mut self, p: &Value) -> Answer {
        let fields = p.as_object().ok_or(INVALID)?;
        if fields
            .keys()
            .any(|k| !matches!(k.as_str(), "analysisId" | "repoOffset" | "worktreeOffset"))
        {
            return Err(INVALID);
        }
        let mut ro = offset(p, "repoOffset")?;
        let mut wo = offset(p, "worktreeOffset")?;
        self.expire();
        let (id, snapshot) = if let Some(id) = fields.get("analysisId") {
            let id = id
                .as_str()
                .filter(|v| !v.is_empty() && v.encode_utf16().count() <= 128)
                .ok_or(INVALID)?;
            let index = self
                .readers
                .iter()
                .position(|(key, _, _)| key == id)
                .ok_or(EXPIRED)?;
            let (id, _, snapshot) = self.readers.remove(index).ok_or(EXPIRED)?;
            (id, snapshot)
        } else if let Some((_, snapshot)) = &self.latest {
            (Uuid::new_v4().to_string(), snapshot.clone())
        } else {
            return Ok(json!({"empty":true}));
        };
        let repos = snapshot["repos"].as_array().ok_or(UNAVAILABLE)?;
        let worktrees = snapshot["worktrees"].as_array().ok_or(UNAVAILABLE)?;
        let mut header = Value::Object(
            snapshot
                .as_object()
                .ok_or(UNAVAILABLE)?
                .iter()
                .filter(|(key, _)| !matches!(key.as_str(), "repos" | "worktrees"))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        );
        header["repoCount"] = repos.len().into();
        ro = ro.min(repos.len());
        wo = wo.min(worktrees.len());
        let first_repo = ro;
        let first_worktree = wo;
        let mut remaining = PAGE_ROWS;
        ro += remaining.min(repos.len() - ro);
        remaining -= ro - first_repo;
        if ro == repos.len() {
            wo += remaining.min(worktrees.len() - wo)
        }
        let done = ro == repos.len() && wo == worktrees.len();
        let page = json!({"empty":false,"page":{"analysisId":id,"header":header,"repos":&repos[first_repo..ro],
            "worktrees":&worktrees[first_worktree..wo],"nextRepoOffset":ro,"nextWorktreeOffset":wo,"done":done}});
        if serde_json::to_vec(&page).map_err(|_| UNAVAILABLE)?.len() > MAX_BYTES {
            return Err(UNAVAILABLE);
        }
        if !done {
            self.retain(id, snapshot);
        }
        Ok(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cached_consumers_have_bounded_independent_lifetimes() {
        let mut cache = Pages::default();
        let row = json!({"topLevelItems":[{"name":"sensitive","path":"/root/file","sizeBytes":13},
            {"name":"Other","path":"","sizeBytes":7}],"omittedTopLevelItemCount":2,"omittedTopLevelSizeBytes":7});
        let analysis = json!({"scannedAt":1,"repos":[],"worktrees":vec![row;PAGE_ROWS+1]});
        cache.publish(&analysis);
        let cached = cache.cached();
        assert_eq!(cached["worktrees"][0]["omittedTopLevelItemCount"], 3);
        assert_eq!(cached["worktrees"][0]["omittedTopLevelSizeBytes"], 20);
        assert!(!cached.to_string().contains("sensitive"));
        let mut ids = Vec::new();
        for _ in 0..=MAX_READERS {
            let first = cache.page(&json!({})).unwrap();
            ids.push(first["page"]["analysisId"].clone());
        }
        assert_eq!(cache.readers.len(), MAX_READERS);
        assert_eq!(cache.page(&json!({"analysisId":ids[0]})), Err(EXPIRED));
        cache.readers.front_mut().unwrap().1 = Instant::now() - CURSOR_TTL;
        assert_eq!(cache.page(&json!({"analysisId":ids[1]})), Err(EXPIRED));
        cache.latest.as_mut().unwrap().0 = Instant::now() - CACHE_TTL;
        assert!(cache.cached().is_null());
        let done = cache
            .page(&json!({"analysisId":ids[2],"worktreeOffset":PAGE_ROWS}))
            .unwrap();
        assert_eq!(done["page"]["done"], true);
        assert_eq!(done["page"]["worktrees"].as_array().unwrap().len(), 1);
        assert_eq!(cache.page(&json!({"analysisId":ids[2]})), Err(EXPIRED));
    }
}
