//! Bound provider cursors to their host, method and original request.
use crate::shares::{DENIED, Fault};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::Mutex,
    time::{Duration, Instant},
};
use uuid::Uuid;

struct Entry {
    id: Uuid,
    scope: ring::digest::Digest,
    value: String,
    created: Instant,
}
#[derive(Default)]
pub(super) struct Pages(Mutex<VecDeque<Entry>>);
impl Pages {
    pub(super) fn resolve(
        &self,
        scope: ring::digest::Digest,
        id: Option<Uuid>,
    ) -> Result<Option<String>, Fault> {
        let Some(id) = id else { return Ok(None) };
        let rows = self.0.lock().map_err(|_| DENIED)?;
        let entry = rows
            .iter()
            .find(|it| {
                it.id == id
                    && it.scope.as_ref() == scope.as_ref()
                    && it.created.elapsed() < Duration::from_secs(600)
            })
            .ok_or(DENIED)?;
        Ok(Some(entry.value.clone()))
    }
    pub(super) fn stash(&self, scope: ring::digest::Digest, v: &mut Value) -> Result<(), Fault> {
        if let Some(token) = v["next"].as_str() {
            let id = Uuid::new_v4();
            let mut rows = self.0.lock().map_err(|_| DENIED)?;
            if rows.len() >= 128 {
                rows.pop_front();
            }
            rows.push_back(Entry {
                id,
                scope,
                value: token.to_string(),
                created: Instant::now(),
            });
            v["next"] = json!(id);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn page_keys_pin_the_method_and_selector_and_expire() {
        let pages = Pages::default();
        let scope = |s: &str| ring::digest::digest(&ring::digest::SHA256, s.as_bytes());
        let a = scope("calendar A");
        let mut reply = json!({"items":[],"next":"google-private-page"});
        pages.stash(a, &mut reply).unwrap();
        assert!(!reply.to_string().contains("google-private-page"));
        let key = Some(serde_json::from_value(reply["next"].clone()).unwrap());
        assert_eq!(
            pages.resolve(a, key).unwrap().unwrap(),
            "google-private-page"
        );
        assert_eq!(pages.resolve(scope("calendar B"), key), Err(DENIED));
        pages.0.lock().unwrap()[0].created -= Duration::from_secs(601);
        assert_eq!(pages.resolve(a, key), Err(DENIED));
        for _ in 0..135 {
            pages.stash(a, &mut json!({"next":"token"})).unwrap();
        }
        assert_eq!(pages.0.lock().unwrap().len(), 128);
    }
}
