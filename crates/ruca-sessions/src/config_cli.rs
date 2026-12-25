use clap::{Args, Subcommand};
use ruca_sessions::{Uuid, chat::Chats};
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
};
#[derive(Args)]
pub struct Destination {
    file: PathBuf,
    #[arg(long, default_value = ".")]
    cwd: PathBuf,
    /// Give the newly registered bot a different local name.
    #[arg(long)]
    name: Option<String>,
    /// Import just the provider and role.
    #[arg(long)]
    omit_prompts: bool,
}
#[derive(Subcommand)]
pub enum ConfigCommand {
    /// Export the provider and role. Include only manually selected named prompts.
    Export {
        bot: Uuid,
        #[arg(long, conflicts_with = "prompt")]
        include_prompts: bool,
        #[arg(long)]
        prompt: Vec<String>,
        /// Create a new private JSON file. Defaults to stdout.
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Show the exact effective fields and a digest bound to the target workspace.
    Preview {
        #[command(flatten)]
        destination: Destination,
    },
    /// Apply the exact reviewed plan without executing any imported text.
    Apply {
        #[command(flatten)]
        destination: Destination,
        #[arg(long)]
        plan: String,
    },
}
pub fn run(chats: &Chats, command: ConfigCommand) -> io::Result<()> {
    match command {
        ConfigCommand::Export {
            bot,
            include_prompts,
            prompt,
            output,
        } => {
            let bytes = chats.export_config(bot, include_prompts, &prompt)?;
            if let Some(path) = output {
                let parent = path
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(Path::new("."));
                let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
                tmp.write_all(&bytes)?;
                tmp.as_file().sync_all()?;
                tmp.persist_noclobber(path).map_err(|e| e.error)?;
            } else {
                ruca_sessions::written(io::stdout().lock().write_all(&bytes))
            }
        }
        ConfigCommand::Preview { destination: d } => println!(
            "{}",
            serde_json::to_string_pretty(&chats.preview_config(
                &d.file,
                &d.cwd,
                d.name.as_deref(),
                d.omit_prompts
            )?)?
        ),
        ConfigCommand::Apply {
            destination: d,
            plan,
        } => println!(
            "{}",
            serde_json::to_string_pretty(&chats.apply_config(
                &d.file,
                &d.cwd,
                d.name.as_deref(),
                d.omit_prompts,
                &plan
            )?)?
        ),
    }
    Ok(())
}
