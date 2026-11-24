use serde_json::{Value, json};
pub enum ArtifactQuery {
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
