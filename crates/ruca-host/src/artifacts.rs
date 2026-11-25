pub(super) mod publish;
use crate::shares::{DENIED, Fault, INVALID, Shares};
use ruca_artifacts::{Artifacts, MAX_CHUNK};
use ruca_workspace::Store;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    worktree: String,
    cursor: Option<String>,
    #[serde(default = "default_limit")]
    limit: u32,
}
fn default_limit() -> u32 {
    30
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Show {
    worktree: String,
    slug: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    worktree: String,
    slug: String,
    revision: u64,
    #[serde(default)]
    offset: u64,
    #[serde(default = "chunk")]
    length: u32,
}
fn chunk() -> u32 {
    MAX_CHUNK
}
fn fault(e: io::Error) -> Fault {
    match e.kind() {
        io::ErrorKind::PermissionDenied => DENIED,
        io::ErrorKind::NotFound => ("not_found", "This artifact is unavailable"),
        io::ErrorKind::AlreadyExists => ("conflict", "The published artifact revision changed"),
        io::ErrorKind::InvalidInput => INVALID,
        _ => ("internal_error", "Could not read published artifacts"),
    }
}
pub(super) fn dispatch(
    store: &Store,
    grants: &Shares,
    method: &str,
    params: &Value,
) -> Result<Value, Fault> {
    let open = |selector: &str| -> Result<Artifacts, Fault> {
        let share = grants
            .0
            .iter()
            .find(|s| s.matches(selector))
            .ok_or(DENIED)?;
        share.active(store)?;
        Artifacts::with_directory(store.profile_dir(), &share.path, share.directory())
            .map_err(fault)
    };
    match method {
        "artifacts.list" => {
            let p: List = serde_json::from_value(params.clone()).map_err(|_| INVALID)?;
            Ok(json!({"page":open(&p.worktree)?.list(p.cursor.as_deref(),p.limit).map_err(fault)?}))
        }
        "artifacts.show" => {
            let p: Show = serde_json::from_value(params.clone()).map_err(|_| INVALID)?;
            Ok(json!({"artifact":open(&p.worktree)?.show(&p.slug).map_err(fault)?}))
        }
        "artifacts.readChunk" => {
            let p: Read = serde_json::from_value(params.clone()).map_err(|_| INVALID)?;
            Ok(
                json!({"chunk":open(&p.worktree)?.read(&p.slug,p.revision,p.offset,p.length).map_err(fault)?}),
            )
        }
        _ => Err(DENIED),
    }
}
