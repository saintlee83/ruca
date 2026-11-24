use clap::{Args, Subcommand};
use orca_artifacts::{Artifacts, Document, MAX_CHUNK, read_document};
use orca_workspace::Store;
use serde_json::{Value, json};
use std::{io, path::PathBuf};

#[derive(Args)]
pub struct Options {
    /// Active registered worktree that owns this snapshot.
    #[arg(long, global = true, default_value = "active")]
    worktree: PathBuf,
    #[command(subcommand)]
    action: Action,
}
#[derive(Args)]
struct Input {
    /// Worktree-relative HTML or Markdown file to snapshot.
    #[arg(long)]
    file: PathBuf,
    #[arg(long)]
    title: Option<String>,
}
#[derive(Subcommand)]
enum Action {
    Publish {
        #[arg(long)]
        source_key: String,
        #[command(flatten)]
        input: Input,
    },
    Update {
        slug: String,
        #[arg(long)]
        revision: u64,
        #[command(flatten)]
        input: Input,
    },
    Unpublish {
        slug: String,
        #[arg(long)]
        revision: u64,
    },
    List {
        #[arg(long)]
        cursor: Option<String>,
        #[arg(long, default_value_t = 30)]
        limit: u32,
    },
    Lookup {
        #[arg(long)]
        source_key: String,
    },
    Show {
        slug: String,
    },
    Read {
        slug: String,
        #[arg(long)]
        revision: u64,
        #[arg(long, default_value_t = 0)]
        offset: u64,
        #[arg(long,default_value_t=MAX_CHUNK)]
        length: u32,
    },
}
impl Options {
    pub fn run(self, store: &Store, as_json: bool) -> io::Result<()> {
        let (project, ws) = super::resolve_workspace(store, &self.worktree)?;
        if !store
            .workspaces(&project, false)?
            .iter()
            .any(|r| r.path == ws.path)
        {
            return Err(io::Error::other("Select an active, registered worktree"));
        }
        let db = Artifacts::at(store.profile_dir(), &ws.path)?;
        let put =
            |input: Input, source: Option<&str>, id: Option<(&str, u64)>| -> io::Result<Value> {
                let (name, mime, text) = read_document(&ws.path, &input.file)?;
                let doc = Document {
                    filename: &name,
                    mime,
                    title: input.title.as_deref(),
                    content: &text,
                };
                let meta = match (source, id) {
                    (Some(key), None) => db.publish(key, &doc)?,
                    (None, Some((slug, rev))) => db.update(slug, rev, &doc)?,
                    _ => unreachable!(),
                };
                Ok(json!(meta))
            };
        let (key, data) = match self.action {
            Action::Publish { source_key, input } => {
                ("artifact", put(input, Some(&source_key), None)?)
            }
            Action::Update {
                slug,
                revision,
                input,
            } => ("artifact", put(input, None, Some((&slug, revision)))?),
            Action::Unpublish { slug, revision } => {
                db.unpublish(&slug, revision)?;
                ("unpublished", json!({"slug":slug,"revision":revision}))
            }
            Action::List { cursor, limit } => ("page", json!(db.list(cursor.as_deref(), limit)?)),
            Action::Lookup { source_key } => ("artifact", json!(db.lookup(&source_key)?)),
            Action::Show { slug } => ("artifact", json!(db.show(&slug)?)),
            Action::Read {
                slug,
                revision,
                offset,
                length,
            } => ("chunk", json!(db.read(&slug, revision, offset, length)?)),
        };
        super::print(as_json, key, &data, [serde_json::to_string_pretty(&data)?])
    }
}
