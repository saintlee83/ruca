use serde_json::{Value, json};
pub enum ArtifactWriteKind {
    Publish,
    Share,
    Update,
}
pub struct ArtifactWrite {
    pub kind: ArtifactWriteKind,
    pub source_key: String,
    pub content: String,
    pub content_type: String,
    pub file_name: String,
    pub title: Option<String>,
    pub if_match: Option<String>,
}
pub enum ArtifactQuery {
    PublishedLink {
        id: Option<String>,
        source_key: String,
    },
    Write(ArtifactWrite),
    Unshare {
        source_key: String,
        if_match: Option<String>,
    },
    Delete {
        id: String,
        if_match: Option<String>,
    },
    List {
        cursor: Option<String>,
        limit: u32,
    },
    Show {
        slug: String,
    },
    Read {
        slug: String,
        revision: u64,
        offset: u64,
        length: u32,
    },
}
impl ArtifactQuery {
    pub(super) fn rpc(self, worktree: String) -> (&'static str, Option<Value>) {
        let (method, params) = match self {
            Self::PublishedLink { source_key, id } => (
                "artifacts.getPublishedLink",
                json!({"worktree":worktree,"sourceKey":source_key,"id":id}),
            ),
            Self::Write(w) => {
                let method = match w.kind {
                    ArtifactWriteKind::Publish => "artifacts.publish",
                    ArtifactWriteKind::Share => "artifacts.share",
                    ArtifactWriteKind::Update => "artifacts.update",
                };
                let mut p = json!({"worktree":worktree,"sourceKey":w.source_key,"content":w.content,"contentType":w.content_type,"fileName":w.file_name});
                if let Some(t) = w.title {
                    p["title"] = t.into();
                }
                if let Some(g) = w.if_match {
                    p["ifMatch"] = g.into();
                }
                (method, p)
            }
            Self::Unshare {
                source_key,
                if_match,
            } => (
                "artifacts.unshare",
                json!({"worktree":worktree,"sourceKey":source_key,"ifMatch":if_match}),
            ),
            Self::Delete { id, if_match } => (
                "artifacts.delete",
                json!({"worktree":worktree,"id":id,"ifMatch":if_match}),
            ),
            Self::List { cursor, limit } => (
                "artifacts.list",
                json!({"worktree":worktree,"cursor":cursor,"limit":limit}),
            ),
            Self::Show { slug } => ("artifacts.show", json!({"worktree":worktree,"slug":slug})),
            Self::Read {
                slug,
                revision,
                offset,
                length,
            } => (
                "artifacts.readChunk",
                json!({"worktree":worktree,"slug":slug,"revision":revision,"offset":offset,"length":length}),
            ),
        };
        (method, Some(params))
    }
}
