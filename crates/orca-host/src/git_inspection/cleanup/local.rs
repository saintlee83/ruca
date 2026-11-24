use super::*;
#[derive(clap::Subcommand)]
pub(crate) enum Owner {
    Scan(orca_remote::cleanup::Scan),
    Preview(orca_remote::cleanup::Preview),
}
pub(crate) fn owner(command: Owner, paths: &[PathBuf]) -> Result<()> {
    let store = Store::open_default()?;
    ensure!(
        !paths.is_empty(),
        "Choose one or more registered --share-cleanup-worktree paths"
    );
    let pin = Handle::from_file(store.catalog_snapshot()?)?;
    let grants = Grants::prepare(&store, paths, &[], false)?;
    let (preview, params) = match command {
        Owner::Scan(s) => (false, s.params()),
        Owner::Preview(p) => {
            if !p.unsaved.is_empty() {
                grants
                    .report(
                        &store,
                        uuid::Uuid::new_v4(),
                        &json!({"worktreeIds":p.unsaved}),
                    )
                    .map_err(|(c, m)| anyhow::anyhow!("{c}: {m}"))?;
            }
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
