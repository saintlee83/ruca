//! Import a reviewed, local v2 catalog and select unpacked worker content.
use clap::Subcommand;
use ruca_plugins::{
    catalogs::{self, Offer, Pin},
    paired::Candidate,
};
use ruca_workspace::Store;
use std::{io, path::PathBuf};

#[derive(Subcommand)]
pub enum Action {
    /// Inspect a directory containing orca-catalog.json without importing it.
    Inspect {
        folder: PathBuf,
        #[arg(long, default_value_t = 0)]
        offset: usize,
        #[arg(long, default_value_t = 25)]
        limit: usize,
    },
    /// Register the catalog document at its reviewed SHA-256 fingerprint.
    Add {
        alias: String,
        folder: PathBuf,
        #[arg(long)]
        fingerprint: String,
    },
    /// List registered catalogs or page through one alias.
    List {
        alias: Option<String>,
        #[arg(long, default_value_t = 0)]
        offset: usize,
        #[arg(long, default_value_t = 25)]
        limit: usize,
    },
    /// Compute a complete package hash, optionally verifying it against an imported catalog.
    Verify {
        folder: PathBuf,
        #[arg(long)]
        catalog: Option<String>,
    },
    /// Store the approved catalog worker disabled until explicitly enabled.
    Install {
        alias: String,
        folder: PathBuf,
        #[arg(long)]
        fingerprint: String,
    },
    /// Remove the registration while keeping installed packages and source files.
    Remove {
        alias: String,
        #[arg(long)]
        fingerprint: String,
    },
}
pub fn run(store: &Store, action: Action, json: bool) -> io::Result<()> {
    let result = match action {
        Action::Inspect {
            folder,
            offset,
            limit,
        } => catalogs::inspect(&folder, offset, limit)?,
        Action::Add {
            alias,
            folder,
            fingerprint,
        } => Offer::capture(&alias, &folder, &fingerprint)?
            .add(store, &fingerprint)?
            .summary(store)?,
        Action::List {
            alias: None,
            offset: 0,
            limit: 25,
        } => catalogs::list(store)?,
        Action::List { alias: None, .. } => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Select a catalog to page through its entries",
            ));
        }
        Action::List {
            alias: Some(alias),
            offset,
            limit,
        } => Pin::capture(store, &alias)?.page(store, offset, limit)?,
        Action::Verify {
            folder,
            catalog: None,
        } => catalogs::inspect_package(&folder)?,
        Action::Verify {
            folder,
            catalog: Some(alias),
        } => Pin::capture(store, &alias)?.worker(store, &folder)?,
        Action::Install {
            alias,
            folder,
            fingerprint,
        } => Candidate::from_catalog(store, &alias, &folder, &fingerprint)?.apply(
            store,
            false,
            &fingerprint,
        )?,
        Action::Remove { alias, fingerprint } => {
            Pin::capture(store, &alias)?.remove(store, &fingerprint)?
        }
    };
    super::print(
        json,
        "catalog",
        &result,
        [serde_json::to_string_pretty(&result)?],
    )
}
