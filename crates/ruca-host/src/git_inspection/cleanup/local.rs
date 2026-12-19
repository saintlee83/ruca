use super::*;
#[derive(clap::Subcommand)]
pub(crate) enum Owner {
    Scan(ruca_remote::cleanup::Scan),
    Preview(ruca_remote::cleanup::Preview),
    /// Apply only the saved inactive archive policy to explicitly approved worktrees.
    Run {
        /// Protect unsaved changes from a local editor in this one-shot review.
        #[arg(long = "unsaved-worktree", allow_hyphen_values = true)]
        unsaved: Vec<String>,
    },
}
pub(crate) fn owner(command: Owner, paths: &[PathBuf], archives: &[String]) -> Result<()> {
    let store = Store::open_default()?;
    ensure!(
        !paths.is_empty(),
        "Choose one or more registered --share-cleanup-worktree paths"
    );
    let pin = Handle::from_file(store.catalog_snapshot()?)?;
    let grants = Grants::prepare(&store, paths, &[], false)?.approve_archives(&store, archives)?;
    let unsaved = |ids: &[String]| -> Result<()> {
        if !ids.is_empty() {
            grants
                .report(&store, uuid::Uuid::new_v4(), &json!({"worktreeIds":ids}))
                .map_err(|(c, m)| anyhow::anyhow!("{c}: {m}"))?;
        }
        Ok(())
    };
    let (preview, params) = match command {
        Owner::Scan(s) => (false, s.params()),
        Owner::Run { unsaved: ids } => {
            ensure!(
                grants.runnable(),
                "Select --allow-cleanup-archive WORKTREE HEAD"
            );
            unsaved(&ids)?;
            let result = grants
                .run_now(
                    &store,
                    json!({"requestId":uuid::Uuid::new_v4(),"trigger":"cli"}),
                )
                .map_err(|(c, m)| anyhow::anyhow!("{c}: {m}"))?;
            println!("{}", serde_json::to_string_pretty(&result)?);
            return Ok(());
        }
        Owner::Preview(p) => {
            unsaved(&p.unsaved)?;
            (true, p.params()?)
        }
    };
    let result = grants
        .query(&store, preview, &params)
        .map_err(|(code, message)| anyhow::anyhow!("{code}: {message}"))?;
    ensure!(
        Handle::from_file(store.catalog_snapshot()?)? == pin,
        "Catalog changed during cleanup review"
    );
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
