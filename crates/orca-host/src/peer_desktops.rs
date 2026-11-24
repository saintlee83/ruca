//! One declaration per authenticated control socket, grouped by installation through reconnects.
use crate::shares::{Fault, INVALID};
use anyhow::{Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::Mutex,
    time::{Duration, Instant},
};

const GRACE: Duration = Duration::from_secs(60);
const LIMIT: usize = 1024;

fn valid(id: &str) -> bool {
    (8..=128).contains(&id.len())
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

#[derive(Default)]
struct Installation {
    sockets: usize,
    disconnected: Option<Instant>,
}
pub(crate) struct Registry {
    labels: BTreeMap<String, String>,
    clients: Mutex<BTreeMap<String, Installation>>,
}
impl Registry {
    pub fn open(enabled: bool, labels: &[String]) -> Result<Option<Self>> {
        if !enabled && labels.is_empty() {
            return Ok(None);
        }
        ensure!(
            labels.len() <= 2 * LIMIT && labels.len().is_multiple_of(2),
            "Choose up to 1024 installation ID and label pairs"
        );
        let mut names = BTreeMap::new();
        for pair in labels.chunks_exact(2) {
            let name = pair[1].trim();
            ensure!(
                valid(&pair[0])
                    && !name.is_empty()
                    && name.chars().count() <= 80
                    && !name.chars().any(char::is_control),
                "Expected a valid installation ID and a name of 1 to 80 characters"
            );
            ensure!(
                names.insert(pair[0].clone(), name.to_owned()).is_none(),
                "Choose one label for each installation ID"
            );
        }
        Ok(Some(Self {
            labels: names,
            clients: Default::default(),
        }))
    }
    pub fn session(&self) -> Session<'_> {
        Session {
            registry: self,
            installation: None,
        }
    }
    fn sweep(clients: &mut BTreeMap<String, Installation>, now: Instant) {
        clients.retain(|_, state| {
            state
                .disconnected
                .is_none_or(|at| now.saturating_duration_since(at) < GRACE)
        });
    }
}
pub(crate) struct Session<'a> {
    registry: &'a Registry,
    installation: Option<String>,
}
impl Session<'_> {
    pub fn installation(&self) -> Option<&str> {
        self.installation.as_deref()
    }
    pub fn query(&mut self, method: &str, params: Value) -> Result<Value, Fault> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Input {
            client_instance_id: Option<String>,
        }
        if params.get("clientInstanceId").is_some_and(Value::is_null) {
            return Err(INVALID);
        }
        let raw = serde_json::from_value::<Input>(params)
            .map_err(|_| INVALID)?
            .client_instance_id;
        if raw.as_deref().is_some_and(|s| !valid(s)) {
            return Err(INVALID);
        }
        let mut clients = self.registry.clients.lock().unwrap();
        Registry::sweep(&mut clients, Instant::now());
        if method == "host.declareClient" {
            let id = raw.ok_or(INVALID)?;
            if self.installation.as_ref() != Some(&id) {
                let replaces_last = self
                    .installation
                    .as_ref()
                    .and_then(|old| clients.get(old))
                    .is_some_and(|c| c.sockets == 1);
                if clients.len() >= LIMIT && !clients.contains_key(&id) && !replaces_last {
                    return Err((
                        "presence_limit",
                        "Too many desktop installations are connected or reconnecting",
                    ));
                }
                if let Some(old) = self.installation.take()
                    && let Some(state) = clients.get_mut(&old)
                {
                    state.sockets -= 1;
                    if state.sockets == 0 {
                        clients.remove(&old);
                    }
                }
                let entry = clients.entry(id.clone()).or_default();
                entry.sockets += 1;
                entry.disconnected = None;
                self.installation = Some(id);
            }
            return Ok(json!({}));
        }
        let omit = raw.as_ref().or(self.installation.as_ref());
        let peers = clients
            .iter()
            .filter(|(id, state)| {
                Some(*id) != omit && (self.installation.as_ref() != Some(*id) || state.sockets > 1)
            })
            .map(|(id, _)| {
                let name = self
                    .registry
                    .labels
                    .get(id)
                    .map_or("another ruca", String::as_str);
                json!({"name": name})
            })
            .collect::<Vec<_>>();
        Ok(json!({"peers":peers}))
    }
}
impl Drop for Session<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.installation.take() {
            let now = Instant::now();
            let mut clients = self.registry.clients.lock().unwrap();
            Registry::sweep(&mut clients, now);
            if let Some(state) = clients.get_mut(&id) {
                state.sockets -= 1;
                if state.sockets == 0 {
                    state.disconnected = Some(now);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sockets_collapse_to_installations_and_grace_expires_only_after_the_last_leaves() {
        let reg = Registry::open(true, &["desktop-A".into(), "Office".into()])
            .unwrap()
            .unwrap();
        let (mut a, mut a2, mut b, mut observer) =
            (reg.session(), reg.session(), reg.session(), reg.session());
        let declare = |s: &mut Session<'_>, id: &str| {
            s.query("host.declareClient", json!({"clientInstanceId":id}))
                .unwrap()
        };
        let list =
            |s: &mut Session<'_>| s.query("host.peerDesktops", json!({})).unwrap()["peers"].clone();
        declare(&mut a, "desktop-A");
        declare(&mut a2, "desktop-A");
        declare(&mut b, "desktop-B");
        assert_eq!(list(&mut a), json!([{"name":"another ruca"}]));
        assert_eq!(list(&mut b), json!([{"name":"Office"}]));
        declare(&mut a, "desktop-B");
        assert_eq!(list(&mut observer).as_array().unwrap().len(), 2);
        drop(a2);
        assert_eq!(list(&mut b), json!([{"name":"Office"}]));
        let mut returning = reg.session();
        declare(&mut returning, "desktop-A");
        Registry::sweep(&mut reg.clients.lock().unwrap(), Instant::now() + GRACE);
        assert_eq!(list(&mut b), json!([{"name":"Office"}]));
        drop(returning);
        Registry::sweep(&mut reg.clients.lock().unwrap(), Instant::now() + GRACE);
        assert_eq!(list(&mut b), json!([]));
        assert!(
            b.query("host.peerDesktops", json!({"clientInstanceId":null}))
                .is_err()
        );
        assert!(
            b.query("host.declareClient", json!({"clientInstanceId":"bad"}))
                .is_err()
        );
    }
}
