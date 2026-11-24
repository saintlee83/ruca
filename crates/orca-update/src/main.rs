use anyhow::{Context, Result, anyhow, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use clap::{Args, Parser, Subcommand};
use orca_update::{Release, Update, describe, sign, write_new};
use ring::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use semver::Version;
use std::{collections::BTreeMap, fs, path::PathBuf};
#[derive(Parser)]
#[command(
    name = env!("CARGO_BIN_NAME"),
    version,
    about = "Check and stage ruca installers signed by the configured publisher"
)]
struct Cli {
    #[command(subcommand)]
    command: Action,
}
#[derive(Args)]
struct Feed {
    #[arg(long, env = "RUCA_UPDATE_FEED")]
    feed: Option<String>,
    #[arg(long, env = "RUCA_UPDATE_PUBLIC_KEY")]
    public_key: Option<PathBuf>,
}

impl Feed {
    fn check(self) -> Result<Update> {
        let feed = self
            .feed
            .or_else(|| std::env::var("ORCA_UPDATE_FEED").ok())
            .context("Set --feed or RUCA_UPDATE_FEED")?;
        let key = self
            .public_key
            .or_else(|| std::env::var_os("ORCA_UPDATE_PUBLIC_KEY").map(PathBuf::from))
            .context("Set --public-key or RUCA_UPDATE_PUBLIC_KEY")?;
        Update::check(&feed, &key)
    }
}
#[derive(Subcommand)]
enum Action {
    Check(Feed),
    Download {
        #[command(flatten)]
        source: Feed,
        #[arg(long)]
        directory: PathBuf,
    },
    /// Generate a private DER signing key and base64 public key in new files.
    Keygen {
        #[arg(long)]
        private_key: PathBuf,
        #[arg(long)]
        public_key: PathBuf,
    },
    /// Sign one release manifest with TARGET=FILE installers.
    Sign {
        #[arg(long)]
        release: Version,
        #[arg(long)]
        private_key: PathBuf,
        #[arg(long)]
        output: PathBuf,
        #[arg(long, required = true)]
        artifact: Vec<String>,
    },
}
fn main() -> Result<()> {
    match Cli::parse().command {
        Action::Check(f) => {
            let u = f.check()?;
            println!(
                "{} {}",
                if u.available() {
                    "Available"
                } else {
                    "Current"
                },
                u.version()
            );
        }
        Action::Download {
            source: f,
            directory,
        } => println!("{}", f.check()?.download(&directory)?.display()),
        Action::Keygen {
            private_key,
            public_key,
        } => {
            ensure!(
                private_key != public_key
                    && !public_key.try_exists()?
                    && !private_key.try_exists()?,
                "Choose two new key file paths"
            );
            let doc = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
                .map_err(|_| anyhow!("Could not generate a signing key"))?;
            let key = Ed25519KeyPair::from_pkcs8(doc.as_ref())
                .map_err(|_| anyhow!("Invalid generated key"))?;
            write_new(&private_key, doc.as_ref())?;
            write_new(&public_key, STANDARD.encode(key.public_key()).as_bytes())?;
        }
        Action::Sign {
            release,
            private_key,
            output,
            artifact,
        } => {
            let key = Ed25519KeyPair::from_pkcs8_maybe_unchecked(&fs::read(private_key)?)
                .map_err(|_| anyhow!("Invalid Ed25519 PKCS8 key"))?;
            let mut artifacts = BTreeMap::new();
            for spec in artifact {
                let (target, file) = spec.split_once('=').context("Expected TARGET=FILE")?;
                ensure!(
                    matches!(
                        target,
                        "macos-aarch64"
                            | "macos-x86_64"
                            | "linux-aarch64"
                            | "linux-x86_64"
                            | "windows-x86_64"
                            | "windows-aarch64"
                    ),
                    "Unknown desktop target"
                );
                ensure!(
                    artifacts
                        .insert(target.to_owned(), describe(file.as_ref())?)
                        .is_none(),
                    "Duplicate platform"
                );
            }
            write_new(
                &output,
                &sign(
                    &Release {
                        version: release,
                        artifacts,
                    },
                    &key,
                )?,
            )?;
        }
    }
    Ok(())
}
