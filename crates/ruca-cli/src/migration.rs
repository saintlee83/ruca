use clap::Subcommand;
use ruca_workspace::{
    Store,
    migration::{self, PathMap},
};
use std::{io, path::PathBuf};

#[derive(Subcommand)]
pub enum Migration {
    /// Verify the manifest and every blob and snapshot in an offline RPC capture.
    Verify { capture: PathBuf },
    /// Import local projects and groups, and retain the verified bytes in the profile.
    Apply {
        capture: PathBuf,
        /// Original absolute projects root to replace.
        #[arg(long, requires = "local_root")]
        source_root: Option<PathBuf>,
        /// Existing local directory containing those projects.
        #[arg(long, requires = "source_root")]
        local_root: Option<PathBuf>,
    },
    /// List the committed migration IDs and their archive locations.
    List,
}

pub fn run(store: &Store, action: Migration, json: bool) -> io::Result<()> {
    let archive = |digest: &str| store.profile_dir().join("legacy-migrations").join(digest);
    let receipt = match action {
        Migration::List => {
            let receipts = store.migration_receipts()?;
            return super::print(
                json,
                "migrations",
                &receipts,
                receipts.values().map(|r| {
                    format!(
                        "{}  {}",
                        r.migration_id,
                        archive(&r.bundle_sha256).display()
                    )
                }),
            );
        }
        Migration::Verify { capture } => migration::verify(&capture)?,
        Migration::Apply {
            capture,
            source_root,
            local_root,
        } => {
            let mapping = source_root
                .zip(local_root)
                .map(|(source_root, local_root)| PathMap {
                    source_root,
                    local_root,
                });
            store.apply_migration(&capture, mapping.as_ref())?
        }
    };
    super::print(
        json,
        "migration",
        &receipt,
        [format!(
            "{}: {} repositories, {} active folders, {} groups, {} blobs, {} snapshots, SHA-256 {}",
            receipt.migration_id,
            receipt.repositories,
            receipt.active_folders,
            receipt.project_groups,
            receipt.blobs,
            receipt.snapshots,
            receipt.manifest_sha256
        )],
    )
}
