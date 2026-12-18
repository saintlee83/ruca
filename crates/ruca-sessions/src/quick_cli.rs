//! Explicit, local-only exchange with the desktop's saved quick command shape.
use ruca_sessions::{
    Store, Uuid,
    chat::quick::{Action, Mutation, Template},
};
use serde_json::{Value, json};
use std::{
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

#[derive(clap::Args)]
pub struct Options {
    #[arg(long)]
    pub repo: Option<PathBuf>,
    #[command(subcommand)]
    pub command: Action,
}
#[derive(clap::Args)]
pub struct Import {
    id: String,
    #[arg(long)]
    input: PathBuf,
    /// One-based index in a command array or desktop settings.
    #[arg(long,default_value_t=1,value_parser=clap::value_parser!(u32).range(1..))]
    index: u32,
    #[arg(long)]
    repo: Option<PathBuf>,
    #[arg(long)]
    agent: Option<String>,
    #[arg(long)]
    label: Option<String>,
    #[arg(long)]
    revision: Option<Uuid>,
}
#[derive(clap::Args)]
pub struct Export {
    id: String,
    #[arg(long)]
    repo: Option<PathBuf>,
    #[arg(long)]
    output: PathBuf,
}
fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "Check the selected command, project and agent",
    )
}
fn scope(repo: Option<&Path>) -> io::Result<(Option<Uuid>, Option<std::fs::File>)> {
    let Some(repo) = repo else {
        return Ok((None, None));
    };
    let store = ruca_workspace::Store::open_default()?;
    let project = store.get(repo)?;
    let key = match store.repo_settings_registration(&project)? {
        Some(key) => key,
        None => store.grant_repo_settings(&project)?,
    };
    let pin = store
        .hold_repo_settings_grant(&project, &key)?
        .ok_or_else(invalid)?;
    Ok((Some(key.parse().map_err(|_| invalid())?), Some(pin)))
}
pub fn run(store: &Store, repo: Option<&Path>, change: Option<Mutation>) -> io::Result<()> {
    let (registration, _pin) = scope(repo)?;
    let entries = store.chats()?.quick_commands(registration, change)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({"terminalQuickCommands":entries}))?
    );
    Ok(())
}
#[derive(serde::Deserialize)]
#[serde(untagged)]
enum Source {
    Bare(String),
    Full {
        #[serde(default)]
        label: String,
        text: String,
        #[serde(default)]
        agent: bool,
        project: Option<PathBuf>,
        append_enter: Option<bool>,
    },
}
pub fn import(store: &Store, opt: Import) -> io::Result<()> {
    const LIMIT: u64 = 8 * 1024 * 1024;
    if !opt.input.is_file() {
        return Err(invalid());
    }
    let mut data = Vec::new();
    std::fs::File::open(&opt.input)?
        .take(LIMIT + 1)
        .read_to_end(&mut data)?;
    if data.len() as u64 > LIMIT {
        return Err(invalid());
    }
    let mut json: Value = serde_json::from_slice(&data)?;
    let array = if json.is_array() {
        &mut json
    } else {
        json.pointer_mut("/settings/quick_commands")
            .ok_or_else(invalid)?
    };
    let selected = array
        .get_mut((opt.index - 1) as usize)
        .ok_or_else(invalid)?
        .take();
    let (label, text, agent, project, append_enter) = match serde_json::from_value(selected)? {
        Source::Bare(text) => (String::new(), text, false, None, true),
        Source::Full {
            label,
            text,
            agent,
            project,
            append_enter,
        } => (label, text, agent, project, append_enter.unwrap_or(true)),
    };
    if project.as_deref().map(Path::canonicalize).transpose()?
        != opt.repo.as_deref().map(Path::canonicalize).transpose()?
    {
        return Err(invalid());
    }
    let label = opt.label.unwrap_or_else(|| {
        if label.trim().is_empty() {
            opt.id.clone()
        } else {
            label
        }
    });
    let command = match (agent, opt.agent) {
        (true, Some(agent)) => Template::AgentPrompt {
            id: opt.id,
            label,
            agent,
            prompt: text,
            append_enter,
        },
        (false, None) => Template::TerminalCommand {
            id: opt.id,
            label,
            command: text,
            append_enter,
        },
        _ => return Err(invalid()),
    };
    run(
        store,
        opt.repo.as_deref(),
        Some(Mutation::Upsert {
            command,
            revision: opt.revision,
        }),
    )
}
pub fn export(store: &Store, opt: Export) -> io::Result<()> {
    let (registration, _pin) = scope(opt.repo.as_deref())?;
    let project = opt.repo.as_deref().map(Path::canonicalize).transpose()?;
    let project = project
        .as_deref()
        .map(|p| p.to_str().ok_or_else(invalid))
        .transpose()?;
    let mut selected = None;
    for row in store.chats()?.quick_commands(registration, None)? {
        let (id, label, text, agent, append_enter) = match row.command {
            Template::TerminalCommand {
                id,
                label,
                command,
                append_enter,
            } => (id, label, command, false, append_enter),
            Template::AgentPrompt {
                id,
                label,
                prompt,
                append_enter,
                ..
            } => (id, label, prompt, true, append_enter),
        };
        if id == opt.id {
            selected = Some(
                json!({"label":label,"text":text,"agent":agent,"project":project,"append_enter":append_enter}),
            );
            break;
        }
    }
    let data = serde_json::to_vec_pretty(&[selected.ok_or_else(invalid)?])?;
    let parent = opt
        .output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(&data)?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(&opt.output).map_err(|e| e.error)?;
    Ok(())
}
