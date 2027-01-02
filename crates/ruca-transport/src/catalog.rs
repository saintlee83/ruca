//! Read-only runtime catalog methods and display projections.
#[derive(Clone, Copy)]
pub enum Query {
    Status,
    Repositories,
    Worktrees,
    Activity,
}

impl Query {
    pub fn method(self) -> &'static str {
        match self {
            Self::Status => "status.get",
            Self::Repositories => "repo.list",
            Self::Worktrees => "worktree.list",
            Self::Activity => "activity.list",
        }
    }
}

use serde_json::Value;

pub const GIT_REVERT_CONFLICT: &str = "git.conflict-operation.revert.v1";
pub const SEARCH_CANONICAL_REFS: &str = "repo.search-canonical-refs.v1";
pub const SEARCH_QUALIFIED_REFS: &str = "repo.search-qualified-refs.v1";
/// An explicit checkout hook preview that keeps approvals and scripts inert.
pub const CHECKOUT_HOOKS: &str = "repo.hooks.checkout.v1";
pub const SOURCE_HOOKS: &str = "repo.hooks.local-source.v1";

pub fn rpc_request(id: &str, method: &str, token: &str, params: Option<Value>) -> Value {
    let mut rpc = serde_json::json!({"id":id,"method":method,"deviceToken":token});
    if let Some(params) = params {
        rpc["params"] = params;
    }
    rpc
}

pub fn check_reply(reply: &Value, id: &str) -> Result<(), &'static str> {
    if reply["id"] != id {
        return Err("Response did not match the request");
    }
    let valid = match reply["ok"].as_bool() {
        Some(true) => reply.get("result").is_some() && reply["_meta"]["runtimeId"].is_string(),
        Some(false) => {
            reply["error"]["code"].is_string()
                && reply["error"]["message"].is_string()
                && reply.get("_meta").is_none_or(|meta| {
                    meta.get("runtimeId")
                        .is_some_and(|id| id.is_null() || id.is_string())
                })
        }
        None => false,
    };
    if valid {
        Ok(())
    } else {
        Err("Invalid Orca RPC response")
    }
}

const ROW_LIMIT: usize = 512;

/// A worktree path can be used verbatim by another request. Never shorten
/// it into a different directory, even when both directories are shared.
pub const WORKTREE_PATH_BYTES: usize = 4096;

pub enum Report {
    Status(Vec<(&'static str, String)>),
    Rows {
        title: &'static str,
        rows: Vec<(String, String, String)>,
        total: usize,
        partial: bool,
    },
}

fn field(value: &Value, key: &str) -> Option<String> {
    value[key]
        .as_str()
        .map(|s| s.chars().filter(|c| !c.is_control()).take(1024).collect())
}

pub fn display_reply(query: Query, reply: &Value) -> Result<Report, &'static str> {
    if reply["ok"] != true {
        if matches!(query, Query::Activity)
            && matches!(
                reply["error"]["code"].as_str(),
                Some("permission_denied" | "method_not_found")
            )
        {
            return Err("This host must support activity sharing and run with --share-activity.");
        }
        return Err(
            "The host rejected this read request. Check the access link and its permissions.",
        );
    }
    let result = &reply["result"];
    if !result.is_object() {
        return Err("The host returned an invalid result.");
    }
    if matches!(query, Query::Status) {
        let runtime = field(result, "runtimeId")
            .or_else(|| field(&reply["_meta"], "runtimeId"))
            .ok_or("Missing runtime identity.")?;
        let mut rows = vec![("Runtime", runtime)];
        for (key, label) in [
            ("machineName", "Machine"),
            ("hostPlatform", "Platform"),
            ("appVersion", "Host version"),
            ("graphStatus", "Graph status"),
            ("deviceScope", "Access scope"),
        ] {
            if let Some(value) = field(result, key) {
                rows.push((label, value));
            }
        }
        for (key, label) in [
            ("runtimeProtocolVersion", "Runtime protocol"),
            ("liveTabCount", "Live tabs"),
            ("liveLeafCount", "Live panes"),
        ] {
            if let Some(value) = result[key].as_u64() {
                rows.push((label, value.to_string()));
            }
        }
        return Ok(Report::Status(rows));
    }
    let (key, title, detail) = match query {
        Query::Repositories => ("repos", "Projects", "kind"),
        Query::Worktrees => ("worktrees", "Worktrees", "branch"),
        Query::Activity => ("items", "Activity", "state"),
        Query::Status => unreachable!(),
    };
    let items = result[key]
        .as_array()
        .ok_or("The host returned an invalid catalog.")?;
    let mut rows = Vec::with_capacity(items.len().min(ROW_LIMIT));
    for item in items.iter().take(ROW_LIMIT) {
        let path = item["path"]
            .as_str()
            .ok_or("The host returned a row without a directory.")?;
        // Web file and terminal buttons use this value, and desktop can
        // prefill a tab request. An empty path disables those actions.
        let path = if path.len() <= WORKTREE_PATH_BYTES && !path.chars().any(char::is_control) {
            path.to_owned()
        } else {
            String::new()
        };
        let name = field(item, "displayName")
            .filter(|s| !s.is_empty())
            .or_else(|| field(item, "id"))
            .unwrap_or_default();
        rows.push((name, field(item, detail).unwrap_or_default(), path));
    }
    let total = result["totalCount"]
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(items.len())
        .max(items.len());
    let partial = total > rows.len() || result["truncated"] == true;
    Ok(Report::Rows {
        title,
        rows,
        total,
        partial,
    })
}

// getDiskBaselineSignature in upstream uses two wrapping FNV lanes over JavaScript UTF-16 units.
pub fn disk_signature(text: &str) -> String {
    let mut signature = DiskSignature::default();
    signature.update(text);
    signature.finish()
}

/// Accumulates the editor's disk signature over complete UTF-8 segments.
pub struct DiskSignature {
    a: u32,
    b: u32,
    units: usize,
}
impl Default for DiskSignature {
    fn default() -> Self {
        Self {
            a: 2166136261,
            b: 84696351,
            units: 0,
        }
    }
}
impl DiskSignature {
    pub fn update(&mut self, text: &str) {
        for unit in text.encode_utf16() {
            self.a = (self.a ^ u32::from(unit)).wrapping_mul(16777619);
            self.b = (self.b ^ u32::from(unit)).wrapping_mul(1099511627);
            self.units += 1;
        }
    }
    pub fn finish(self) -> String {
        format!("{:x}-{:x}-{:x}", self.a, self.b, self.units)
    }
}
pub const STAGED_TEXT: &str = "files.write.staged.v1";

/// Connection-scoped creation of a new binary file with an end-to-end digest.
pub const CHAT_ATTACHMENT_READ: &str = "ruca.chatAttachmentRead.v1";
pub const CHAT_UPLOAD: &str = "ruca.chatAttachmentUpload.v1";
pub const CHAT_UPLOAD_STREAM: &str = "agent-session.attachment-upload-stream.v1";
pub const CHAT_STREAM_BYTES: usize = 256 * 1024;
pub const CHAT_STREAM_FRAMES: usize = 8;
pub const CHAT_UPLOAD_CHUNK: usize = UPLOAD_CHUNK_BYTES;
pub const CHAT_UPLOAD_MAX: u64 = UPLOAD_MAX_BYTES;
pub const BINARY_REPLACE: &str = "files.replace-with-upload.v1";
pub const DELETE_DIRECTORY: &str = "ruca.files.deleteDirectory.v1";
pub const RENAME_DIRECTORY: &str = "ruca.files.renameDirectory.v1";
pub const COPY_DIRECTORY: &str = "ruca.files.copyDirectory.v1";
pub const FOLDER_UPLOAD: &str = "ruca.files.folderUpload.v1";
pub const RESUMABLE_UPLOAD: &str = "ruca.files.resumableUpload.v1";
pub const UPLOAD_NEW: &str = "files.upload.new.v1";
pub const STAGED_UPLOAD: &str = "files.upload.staged.v1";
pub const UPLOAD_INLINE: &str = "files.writeBase64.createOnly.v1";
pub const UPLOAD_CHUNK_BYTES: usize = 384 * 1024;
pub const UPLOAD_MAX_BYTES: u64 = 50 * 1024 * 1024;

/// Connect only a registered, owner-approved SSH target.
pub const APPROVED_SSH_CONNECT: &str = "ssh.connect.approved.v1";
/// The gateway browses through a pinned runtime with an explicitly shared directory.
pub const APPROVED_SSH_BROWSE: &str = "ssh.browseDirectory.approved.v1";
/// Forget only an owner-approved SSH registration generation.
pub const APPROVED_SSH_REMOVE: &str = "ssh.remove.approved.v1";
pub const CLIPBOARD_IMAGE_UPLOAD: &str = "ruca.clipboard.images.v1";
pub const CLIPBOARD_CHUNK: usize = 512 * 1024;
pub const CLIPBOARD_MAX: usize = 24 * 1024 * 1024;
pub const APPROVED_REPO_CLONE: &str = "repo.clone.approved.v1";
pub const APPROVED_CLONE_CHECK: &str = "repo.checkCloneTarget.approved.v1";
pub const APPROVED_REPO_CREATE: &str = "repo.create.approved.v1";
pub const APPROVED_REPO_ADD: &str = "repo.add.approved.v1";
pub const APPROVED_SSH_MOVE: &str = "ssh.updateTarget.approvedAddress.v1";
pub const APPROVED_SSH_ADD: &str = "ssh.addTarget.approved.v1";
pub const APPROVED_SSH_LABEL: &str = "ssh.update.label.v1";
/// Start only a fixed operator-approved PTY command in its registered workspace.
pub const APPROVED_LEGACY_RESTORE: &str = "terminal.create.legacyRestore.approved.v1";
pub const TERMINAL_TEXT_EDIT: &str = "files.writeTerminalArtifact.sha256.v1";
pub const APPROVED_TERMINAL_LINKS: &str = "files.resolveTerminalPath.approved.v1";
pub const SESSION_RESUME: &str = "ruca.session.resumeArgs.v1";
pub const REMOVE_IMPORT: &str = "ruca.session.removeImport.v1";
pub const APPROVED_COMMIT_ACTION: &str = "ruca.git.commitAction.v1";
pub const GIT_SEQUENCE: &str = "ruca.git.sequence.v1";
pub const WORKTREE_SLEEP: &str = "ruca.worktree.sleep.v1";
pub const TERMINAL_RECOVERY: &str = "ruca.terminal.recovery.v1";
pub const RECOVER_TERMINAL_PANE: &str = "ruca.terminal.recoverPane.v1";
pub const APPROVED_TERMINAL_SET_STOP: &str = "ruca.terminal.stopSet.v1";
pub const APPROVED_TERMINAL_CREATE: &str = "terminal.create.approved.v1";

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn remote_projects_only_display_project_fields_and_rpc_errors_stay_private() {
        let reply = json!({"ok":true,"result":{"repos":[{"displayName":"프로젝트","path":"/work","kind":"folder","hookSettings":{"deviceToken":"private"}}]}});
        let Ok(Report::Rows {
            rows,
            total,
            partial,
            ..
        }) = display_reply(Query::Repositories, &reply)
        else {
            panic!("expected project rows");
        };
        assert_eq!(
            rows,
            vec![("프로젝트".into(), "folder".into(), "/work".into())]
        );
        assert_eq!((total, partial), (1, false));
        let error = display_reply(
            Query::Status,
            &json!({"ok":false,"error":{"message":"raw credential"}}),
        )
        .err()
        .unwrap();
        assert!(!error.contains("raw credential"));
    }

    #[test]
    fn worktree_paths_are_complete_or_unavailable_and_never_silently_rewritten() {
        // A host can grant both a path and its ancestor. A shortened string can be
        // the exact name of a different workspace, including in the web client.
        let prefix = "/abc".repeat(256);
        let long = format!("{prefix}/workspace");
        let limit = "/한".repeat(1024);
        let rows = [
            prefix.as_str(),
            long.as_str(),
            limit.as_str(),
            &format!("{limit}a"),
            "/work\nspace",
            "/workspace",
        ];
        let values = rows.map(|path| json!({"path":path,"displayName":"n".repeat(1200)}));
        let reply = json!({"ok":true,"result":{"worktrees":values}});
        let Ok(Report::Rows { rows, total, .. }) = display_reply(Query::Worktrees, &reply) else {
            panic!("expected worktrees");
        };
        assert_eq!(total, 6);
        assert_eq!(rows[1].0.len(), 1024);
        assert_eq!(rows[0].2, prefix);
        assert_eq!(rows[1].2, long);
        assert_eq!(rows[2].2, limit);
        assert!(rows[3].2.is_empty());
        assert!(rows[4].2.is_empty());
        assert_eq!(rows[5].2, "/workspace");
    }

    #[test]
    fn status_and_truncated_worktree_results_use_the_runtime_contract() {
        let status = json!({"ok":true,"_meta":{"runtimeId":"host"},"result":{"liveTabCount":3,"remoteControl":{"deviceToken":"secret"}}});
        let Ok(Report::Status(fields)) = display_reply(Query::Status, &status) else {
            panic!("expected status");
        };
        assert_eq!(
            fields,
            [("Runtime", "host".into()), ("Live tabs", "3".into())]
        );
        let trees = json!({"ok":true,"result":{"truncated":true,"totalCount":2,"worktrees":[{"displayName":"Docs","branch":"docs","path":"/home/docs"}]}});
        let Ok(Report::Rows {
            rows,
            total,
            partial,
            ..
        }) = display_reply(Query::Worktrees, &trees)
        else {
            panic!("expected worktrees");
        };
        assert_eq!(rows, [("Docs".into(), "docs".into(), "/home/docs".into())]);
        assert_eq!((total, partial), (2, true));
    }
}
