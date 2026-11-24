//! On a live managed cell, stop admitting new connections for selected hosts.
use super::{Cell, Reply, auth::host_id, error, reply};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Action {
    Start,
    Cancel,
    Status,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Request {
    pub action: Action,
    pub relay_host_ids: Vec<String>,
}

impl Request {
    pub fn validate(&self) -> Result<()> {
        let ids = &self.relay_host_ids;
        ensure!(
            (1..=64).contains(&ids.len()) && ids.iter().all(|s| host_id(s)),
            "select 1 to 64 valid relay host IDs"
        );
        ensure!(
            ids.iter().collect::<HashSet<_>>().len() == ids.len(),
            "a host appears twice"
        );
        Ok(())
    }
}

pub(super) fn apply(cell: &Cell, value: Value) -> Reply {
    let Ok(request) = serde_json::from_value::<Request>(value) else {
        return error(400, "invalid_cohort");
    };
    if request.validate().is_err() {
        return error(400, "invalid_cohort");
    }
    let state = cell.state.lock().unwrap();
    match state.store.update_drain(&request) {
        Ok(Some(states)) => {
            let hosts: Vec<_> = request
                .relay_host_ids
                .iter()
                .zip(states)
                .map(|(id, draining)| {
                    let open = state
                        .seats
                        .get(id)
                        .map_or(0, |seat| seat.connection_count());
                    json!({"relayHostId":id,"draining":draining,"openConnections":open})
                })
                .collect();
            reply(200, json!({"hosts":hosts}))
        }
        Ok(None) => error(409, "unknown_cohort_host"),
        Err(_) => error(503, "cell_unavailable"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    #[test]
    fn a_drain_survives_restart_and_unknown_hosts_roll_back_the_entire_batch() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let a = "aaaaaaaaaaaaaaaa";
        let b = "bbbbbbbbbbbbbbbb";
        let req = |action, ids: &[&str]| Request {
            action,
            relay_host_ids: ids.iter().map(|s| s.to_string()).collect(),
        };
        let store = Store::open(tmp.path())?;
        assert!(store.assign(a, "owner")?);
        assert!(store.update_drain(&req(Action::Start, &[a, b]))?.is_none());
        assert!(!store.draining(a)?);
        assert!(store.assign(b, "another")?);
        assert_eq!(
            store.update_drain(&req(Action::Start, &[a, b]))?,
            Some(vec![true, true])
        );
        assert_eq!(
            store.update_drain(&req(Action::Start, &[a]))?,
            Some(vec![true])
        );
        drop(store);
        let reopened = Store::open(tmp.path())?;
        assert_eq!(
            reopened.update_drain(&req(Action::Cancel, &[b]))?,
            Some(vec![false])
        );
        assert!(reopened.draining(a)?);
        assert!(req(Action::Start, &[a, a]).validate().is_err());
        Ok(())
    }
}
