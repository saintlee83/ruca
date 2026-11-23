use anyhow::Result;
use clap::{Parser, ValueEnum};
use orca_remote::{Offer, Query, inspect};
use std::{fs::File, io, path::PathBuf};

#[derive(Parser)]
#[command(version, about = "Inspect a directly paired Orca runtime")]
struct Cli {
    #[arg(value_enum)]
    query: Action,
    /// File containing the runtime pairing link or bare code. Use - to read stdin.
    #[arg(long, default_value = "-")]
    pairing_file: PathBuf,
}
#[derive(Clone, Copy, ValueEnum)]
enum Action {
    Status,
    Repositories,
    Worktrees,
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let result = run(Cli::parse()).await;
    match result {
        Ok(true) => (),
        Ok(false) => std::process::exit(1),
        Err(error) => {
            eprintln!("orca-remote: {error}");
            std::process::exit(1);
        }
    }
}

async fn run(cli: Cli) -> Result<bool> {
    let offer = if cli.pairing_file == std::path::Path::new("-") {
        Offer::read(io::stdin().lock())?
    } else {
        Offer::read(File::open(cli.pairing_file)?)?
    };
    let query = match cli.query {
        Action::Status => Query::Status,
        Action::Repositories => Query::Repositories,
        Action::Worktrees => Query::Worktrees,
    };
    let reply = inspect(offer, query).await?;
    serde_json::to_writer_pretty(io::stdout().lock(), &reply)?;
    println!();
    Ok(reply["ok"] == true)
}
