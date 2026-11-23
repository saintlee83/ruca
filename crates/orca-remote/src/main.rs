use anyhow::Result;
use clap::{Parser, ValueEnum};
use orca_remote::{Offer, Query, inspect};
use std::{
    fs::File,
    io::{self, Read},
    path::PathBuf,
};

#[derive(Parser)]
#[command(version, about = "Inspect a directly paired Orca runtime")]
struct Cli {
    #[arg(value_enum)]
    query: Action,
    /// File containing the runtime pairing link or bare code. Use - to read stdin.
    #[arg(long, default_value = "-")]
    pairing_file: PathBuf,
    /// Inspect a mobile-scoped relay invite through its assigned cell.
    #[arg(long)]
    relay_mobile: bool,
    /// Inspect a loopback runtime on an existing OpenSSH host.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[arg(long, conflicts_with = "relay_mobile")]
    ssh: Option<String>,
}
#[derive(Clone, Copy, ValueEnum)]
enum Action {
    Status,
    Repositories,
    Worktrees,
    Activity,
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
    let reader: Box<dyn Read> = if cli.pairing_file == std::path::Path::new("-") {
        Box::new(io::stdin().lock())
    } else {
        Box::new(File::open(cli.pairing_file)?)
    };
    let query = match cli.query {
        Action::Status => Query::Status,
        Action::Repositories => Query::Repositories,
        Action::Worktrees => Query::Worktrees,
        Action::Activity => Query::Activity,
    };
    let reply = if cli.relay_mobile {
        let mut link = String::new();
        reader.take(132_097).read_to_string(&mut link)?;
        anyhow::ensure!(link.len() <= 132_096, "Access link is too long");
        orca_remote::relay::inspect(&link, query).await?
    } else {
        let offer = Offer::read(reader)?;
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        {
            match cli.ssh {
                Some(alias) => orca_remote::ssh::inspect_via_ssh(&alias, offer, query).await?,
                None => inspect(offer, query).await?,
            }
        }
        #[cfg(any(target_os = "ios", target_os = "android"))]
        {
            inspect(offer, query).await?
        }
    };
    serde_json::to_writer_pretty(io::stdout().lock(), &reply)?;
    println!();
    Ok(reply["ok"] == true)
}
