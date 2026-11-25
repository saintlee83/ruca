use clap::{Args, Subcommand};
use ruca_remote::{ArtifactQuery, ArtifactWrite, ArtifactWriteKind, RuntimeRequest};
use std::path::PathBuf;
#[derive(Args)]
pub struct Options {
    /// Registered worktree path or ID from worktrees.
    #[arg(long)]
    worktree: String,
    #[command(subcommand)]
    action: Action,
}
#[derive(Subcommand)]
enum Action {
    /// Read the current bearer URL and condition for this expressly approved source.
    GetPublishedLink {
        /// Select an older explicit share of this approved source.
        #[arg(long)]
        id: Option<String>,
        #[arg(long)]
        source_key: String,
    },
    /// Create or update a published snapshot and its public link.
    Publish(Write),
    /// Share a snapshot under the owner-selected origin and lifetime.
    Share(Write),
    /// Update an existing live public snapshot.
    Update(Write),
    /// Retire the currently shared document by source key.
    Unshare {
        #[arg(long)]
        source_key: String,
        #[arg(long)]
        if_match: String,
    },
    /// Retire the selected approved document by slug.
    Delete {
        id: String,
        #[arg(long)]
        if_match: String,
    },
    List {
        #[arg(long)]
        cursor: Option<String>,
        #[arg(long, default_value_t = 30)]
        limit: u32,
    },
    Show {
        slug: String,
    },
    /// Read bytes as base64 for the published revision.
    Read {
        slug: String,
        #[arg(long)]
        revision: u64,
        #[arg(long, default_value_t = 0)]
        offset: u64,
        #[arg(long, default_value_t = 65536)]
        length: u32,
    },
}
#[derive(Args)]
struct Write {
    #[arg(long)]
    source_key: String,
    /// File on the client, or - to read UTF-8 from stdin.
    #[arg(long)]
    input: PathBuf,
    /// Display filename sent with the inline content.
    #[arg(long)]
    file_name: String,
    #[arg(long,value_parser=["text/html","text/markdown"])]
    content_type: String,
    #[arg(long)]
    title: Option<String>,
    /// Copy rucaPublication.ifMatch from the preceding response for this source.
    #[arg(long)]
    if_match: String,
}
impl Write {
    fn request(
        self,
        kind: ArtifactWriteKind,
        pairing_stdin: bool,
    ) -> anyhow::Result<ArtifactQuery> {
        let content = super::read_edit_text(&self.input, pairing_stdin, 800 * 1024)?;
        Ok(ArtifactQuery::Write(ArtifactWrite {
            kind,
            source_key: self.source_key,
            content,
            content_type: self.content_type,
            file_name: self.file_name,
            title: self.title,
            if_match: Some(self.if_match),
        }))
    }
}
impl Options {
    pub fn request(self, pairing_stdin: bool) -> anyhow::Result<RuntimeRequest> {
        let operation = match self.action {
            Action::GetPublishedLink { source_key, id } => {
                ArtifactQuery::PublishedLink { source_key, id }
            }
            Action::Publish(w) => w.request(ArtifactWriteKind::Publish, pairing_stdin)?,
            Action::Update(w) => w.request(ArtifactWriteKind::Update, pairing_stdin)?,
            Action::Share(w) => w.request(ArtifactWriteKind::Share, pairing_stdin)?,
            Action::Unshare {
                source_key,
                if_match,
            } => ArtifactQuery::Unshare {
                source_key,
                if_match: Some(if_match),
            },
            Action::Delete { id, if_match } => ArtifactQuery::Delete {
                id,
                if_match: Some(if_match),
            },
            Action::List { cursor, limit } => ArtifactQuery::List { cursor, limit },
            Action::Show { slug } => ArtifactQuery::Show { slug },
            Action::Read {
                slug,
                revision,
                offset,
                length,
            } => ArtifactQuery::Read {
                slug,
                revision,
                offset,
                length,
            },
        };
        Ok(RuntimeRequest::Artifact {
            worktree: self.worktree,
            operation,
        })
    }
}
