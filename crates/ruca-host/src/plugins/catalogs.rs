use super::*;
use ruca_plugins::catalogs::{Offer, Pin};
use std::{path::Path, sync::Mutex};

#[derive(clap::Args)]
#[group(skip)]
pub(super) struct Options {
    /// List this registered catalog and its release metadata.
    #[arg(long, value_name = "ALIAS")]
    share_plugin_catalog: Vec<String>,
    /// Offer one local v2 catalog for registration under a fixed alias.
    #[arg(long,num_args=3,value_names=["ALIAS","DIRECTORY","FINGERPRINT"],action=clap::ArgAction::Append)]
    offer_plugin_catalog: Vec<String>,
    /// Remove this exact registered catalog without uninstalling any worker.
    #[arg(long,num_args=2,value_names=["ALIAS","FINGERPRINT"],action=clap::ArgAction::Append)]
    remove_plugin_catalog: Vec<String>,
    /// Authorize a disabled install of this verified catalog release.
    #[arg(long,num_args=3,value_names=["ALIAS","WORKER_DIRECTORY","WORKER_FINGERPRINT"],action=clap::ArgAction::Append)]
    pub(super) install_catalog_worker: Vec<String>,
}
pub(super) struct Catalogs {
    selected: Mutex<BTreeMap<String, Pin>>,
    removable: BTreeSet<String>,
    offers: BTreeMap<String, Offer>,
    enabled: bool,
}
impl Catalogs {
    pub(super) fn open(
        store: &Store,
        o: &Options,
        sources: &mut BTreeMap<String, Candidate>,
    ) -> Result<Self> {
        let mut selected = BTreeMap::new();
        let mut removable = BTreeSet::new();
        let mut offers = BTreeMap::new();
        ensure!(
            o.share_plugin_catalog.len()
                + o.offer_plugin_catalog.len() / 3
                + o.remove_plugin_catalog.len() / 2
                <= 32,
            "Select at most 32 catalog permissions"
        );
        for alias in &o.share_plugin_catalog {
            selected.insert(alias.clone(), Pin::capture(store, alias)?);
        }
        for pair in o.remove_plugin_catalog.chunks_exact(2) {
            let pin = Pin::capture(store, &pair[0])?;
            ensure!(
                pin.fingerprint() == pair[1],
                "Review the registered catalog first"
            );
            selected.insert(pair[0].clone(), pin);
            removable.insert(pair[0].clone());
        }
        for triplet in o.offer_plugin_catalog.chunks_exact(3) {
            let offer = Offer::capture(&triplet[0], Path::new(&triplet[1]), &triplet[2])?;
            ensure!(
                !selected.contains_key(&triplet[0])
                    && offers.insert(triplet[0].clone(), offer).is_none(),
                "Each offered catalog needs a distinct alias"
            );
        }
        for triplet in o.install_catalog_worker.chunks_exact(3) {
            let candidate =
                Candidate::from_catalog(store, &triplet[0], Path::new(&triplet[1]), &triplet[2])?;
            ensure!(
                sources
                    .insert(candidate.id().to_string(), candidate)
                    .is_none(),
                "Select one source per plugin"
            );
        }
        let enabled = !selected.is_empty() || !offers.is_empty();
        Ok(Self {
            selected: Mutex::new(selected),
            removable,
            offers,
            enabled,
        })
    }
    pub(super) fn enabled(&self) -> bool {
        self.enabled
    }
    pub(super) fn query(&self, store: &Store, cmd: Command) -> Result<Value, Fault> {
        if !self.enabled {
            return Err(DENIED);
        }
        let mut selected = self.selected.lock().map_err(|_| DENIED)?;
        match cmd {
            CatalogList {
                catalog: Some(alias),
                offset,
                limit,
            } => selected
                .get(&alias)
                .ok_or(DENIED)?
                .page(store, offset, limit)
                .map_err(fault),
            CatalogList {
                catalog: None,
                offset: 0,
                limit: 25,
            } => {
                let mut entries = Vec::new();
                for (key, pin) in selected.iter() {
                    let Ok(mut row) = pin.summary(store) else {
                        continue;
                    };
                    row["canRemove"] = self.removable.contains(key).into();
                    entries.push(row);
                }
                let offered = self
                    .offers
                    .values()
                    .filter_map(Offer::summary)
                    .collect::<Vec<_>>();
                Ok(json!({"catalogs":entries,"offers":offered}))
            }
            CatalogAdd {
                input,
                approval_fingerprint,
            } => {
                let offer = self.offers.get(&input).ok_or(DENIED)?;
                let pin = offer.add(store, &approval_fingerprint).map_err(fault)?;
                selected.insert(input.clone(), pin);
                selected[&input].summary(store).map_err(fault)
            }
            CatalogRemove {
                catalog,
                approval_fingerprint,
            } => {
                if !self.removable.contains(&catalog) {
                    return Err(DENIED);
                }
                let result = selected
                    .get(&catalog)
                    .ok_or(DENIED)?
                    .remove(store, &approval_fingerprint)
                    .map_err(fault)?;
                selected.remove(&catalog);
                Ok(result)
            }
            _ => Err(INVALID),
        }
    }
}
