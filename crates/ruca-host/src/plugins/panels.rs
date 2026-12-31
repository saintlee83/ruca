//! A panel grant is separate from worker inspection, source, activation,
//! commands and logs. It is also absent from the general worker listing.
use super::*;
use std::collections::btree_map::Entry;

pub(super) struct Panels(BTreeMap<String, (Worker, BTreeSet<String>)>);

impl Panels {
    pub(super) fn open(store: &Store, grants: &[String]) -> Result<Self> {
        ensure!(grants.len() <= 64 * 3, "Share up to 64 plugin panels");
        let mut entries = BTreeMap::new();
        for grant in grants.chunks_exact(3) {
            let (plugin, fingerprint, panel) = (&grant[0], &grant[1], &grant[2]);
            let (worker, ids) = match entries.entry(plugin.clone()) {
                Entry::Vacant(entry) => {
                    entry.insert((Worker::capture(store, plugin)?, BTreeSet::new()))
                }
                Entry::Occupied(entry) => entry.into_mut(),
            };
            ensure!(
                worker.fingerprint() == fingerprint,
                "Review the installed plugin fingerprint"
            );
            ensure!(ids.insert(panel.clone()), "Choose each plugin panel once");
            ensure!(
                worker.panel(store, panel).is_ok(),
                "Choose an enabled plugin with a supported static components panel"
            );
        }
        Ok(Self(entries))
    }

    pub(super) fn enabled(&self) -> bool {
        !self.0.is_empty()
    }

    pub(super) fn read(&self, store: &Store, plugin: &str, panel: &str) -> Result<Value, Fault> {
        let (worker, _) = self
            .0
            .get(plugin)
            .filter(|(_, panels)| panels.contains(panel))
            .ok_or(DENIED)?;
        Ok(json!(worker.panel(store, panel).map_err(|_| DENIED)?))
    }
}
