use clap::{Args, Subcommand};
use ruca_workspace::{
    Store,
    managed_skills::{self, Package},
};
use std::{io, path::PathBuf};

#[derive(Args)]
pub struct Skills {
    /// Registered active worktree or its catalog selector.
    #[arg(long, global = true, default_value = "active")]
    worktree: PathBuf,
    #[command(subcommand)]
    action: Action,
}
#[derive(Subcommand)]
enum Action {
    /// Validate a local bundle and calculate its portable SHA-256.
    Inspect { path: PathBuf },
    /// List this profile's installs and their current on-disk status.
    List,
    /// Install a verified bundle into .agents/skills.
    Install {
        path: PathBuf,
        #[arg(long)]
        hash: String,
    },
    /// Replace the expected managed version with a verified local bundle.
    Update {
        path: PathBuf,
        #[arg(long)]
        hash: String,
        #[arg(long)]
        expected: String,
    },
    /// Remove an unchanged managed skill from this workspace.
    Remove {
        name: String,
        #[arg(long)]
        expected: String,
    },
}
impl Skills {
    pub fn run(self, store: &Store, json_output: bool) -> io::Result<()> {
        let target = || super::resolve_workspace(store, &self.worktree);
        let out = match self.action {
            Action::List => managed_skills::list(store, &target()?)?,
            Action::Inspect { path } => Package::read(&path)?.info(),
            Action::Remove { name, expected } => {
                managed_skills::remove(store, &target()?, &name, &expected)?
            }
            action => {
                let (path, hash, expected) = match action {
                    Action::Install { path, hash } => (path, hash, None),
                    Action::Update {
                        path,
                        hash,
                        expected,
                    } => (path, hash, Some(expected)),
                    _ => unreachable!(),
                };
                let bundle = Package::read(&path)?;
                bundle.install(store, &target()?, &hash, expected.as_deref())?
            }
        };
        super::print(
            json_output,
            "skills",
            &out,
            [serde_json::to_string_pretty(&out)?],
        )
    }
}
