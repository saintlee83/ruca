//! Produce a single bounded text preview from local buffers, without external
//! diff programs, textconv, checkout filters or filesystem pathspec expansion.
use super::{review::Preview, *};
use ruca_workspace::index::committed::{self, Side};
use serde::Deserialize;

const LIMIT: usize = 48_000;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Request {
    worktree: String,
    pub(super) member_root_path: String,
    file_path: String,
    old_path: Option<String>,
    #[serde(default)]
    untracked: bool,
    expected_status: Option<String>,
}
impl Request {
    pub(super) fn parse(p: &Value) -> Result<Self, Fault> {
        if ["oldPath", "expectedStatus"]
            .iter()
            .any(|k| p.get(*k).is_some_and(Value::is_null))
        {
            return Err(INVALID);
        }
        let req: Self = serde_json::from_value(p.clone()).map_err(|_| INVALID)?;
        if req.worktree.is_empty()
            || req.member_root_path.is_empty()
            || req.member_root_path.len() > 4096
            || req.untracked && req.old_path.is_some()
            || req.expected_status.as_ref().is_some_and(|v| v.len() > 256)
        {
            return Err(INVALID);
        }
        for name in std::iter::once(&req.file_path).chain(&req.old_path) {
            path(name)?;
            if !name.split('/').all(files::valid_edit_name) {
                return Err(INVALID);
            }
        }
        Ok(req)
    }
}

fn truncate(mut text: String) -> String {
    let mut size = 0;
    for (index, ch) in text.char_indices() {
        size += ch.len_utf16();
        if size > LIMIT {
            text.truncate(index);
            text.push_str("\n... (diff truncated)");
            break;
        }
    }
    text
}

fn untracked(path: &str, bytes: &[u8]) -> String {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return String::new();
    };
    if bytes.contains(&0) {
        return String::new();
    }
    let end = text.floor_char_boundary(text.len().min(LIMIT));
    let content = text[..end].replace('\n', "\n+");
    let suffix = if end < text.len() {
        "\n... (file preview truncated)"
    } else {
        ""
    };
    format!("--- /dev/null\n+++ b/{path}\n+{content}{suffix}")
}

fn patch(
    old: &str,
    new: &str,
    left: &Side,
    right: &Side,
    before: Option<u32>,
    after: Option<u32>,
) -> Result<String, Fault> {
    if matches!(left, Side::Large) || matches!(right, Side::Large) {
        return Err(LARGE);
    }
    let mut text = format!("diff --git a/{old} b/{new}\n");
    match (before, after) {
        (None, Some(mode)) => text.push_str(&format!("new file mode {mode:o}\n")),
        (Some(mode), None) => text.push_str(&format!("deleted file mode {mode:o}\n")),
        (Some(a), Some(b)) if a != b => text.push_str(&format!("old mode {a:o}\nnew mode {b:o}\n")),
        _ => {}
    }
    if old != new {
        text.push_str(&format!("rename from {old}\nrename to {new}\n"));
    }
    let from = if matches!(left, Side::Missing) {
        "/dev/null".into()
    } else {
        format!("a/{old}")
    };
    let to = if matches!(right, Side::Missing) {
        "/dev/null".into()
    } else {
        format!("b/{new}")
    };
    if left.binary() || right.binary() {
        text.push_str(&format!("Binary files {from} and {to} differ\n"));
    } else if left.content() != right.content() {
        let mut patch = git2::Patch::from_buffers(
            left.content().as_bytes(),
            None,
            right.content().as_bytes(),
            None,
            None,
        )
        .map_err(|_| BAD)?;
        let buf = patch.to_buf().map_err(|_| BAD)?;
        let raw = std::str::from_utf8(&buf).map_err(|_| BAD)?;
        let hunks = raw.find("@@ ").ok_or(BAD)?;
        text.push_str(&format!("--- {from}\n+++ {to}\n"));
        text.push_str(&raw[hunks..]);
    } else if matches!(left, Side::Missing) || matches!(right, Side::Missing) {
        text.push_str(&format!("--- {from}\n+++ {to}\n"));
    }
    Ok(text)
}

impl Member {
    pub(super) fn diff(&self, nested: &[PathBuf], key: &hmac::Key, req: Request) -> Answer {
        let review = self.review(nested, key, Some(&req.file_path))?;
        let before = review.row;
        if req
            .expected_status
            .as_deref()
            .is_some_and(|expected| before["statusToken"] != expected)
        {
            return Err(CHANGED);
        }
        let name = &req.file_path;
        let row = before["changes"]
            .as_array()
            .ok_or(BAD)?
            .iter()
            .find(|r| r["path"] == name.as_str() && r["untracked"] == req.untracked)
            .ok_or(DENIED)?;
        let rename = row["oldPath"].as_str();
        if req.old_path.is_some() && req.old_path.as_deref() != rename {
            return Err(CHANGED);
        }
        if row["unmerged"] == true {
            return Err((
                "task_folder_unmerged",
                "Resolve this conflict before previewing the member diff",
            ));
        }
        let text = if req.untracked {
            let raw = review.preview.working.ok_or(CHANGED)?;
            untracked(name, &raw)
        } else {
            self.tracked(review.preview, row, name, rename.unwrap_or(name))?
        };
        if self.review(nested, key, None)?.row["statusToken"] != before["statusToken"] {
            return Err(CHANGED);
        }
        Ok(json!({"diff":text}))
    }
    fn tracked(
        &self,
        preview: Preview,
        row: &Value,
        name: &str,
        old: &str,
    ) -> Result<String, Fault> {
        let repo = self.pin.repository()?;
        let index_mode = preview.index.map(|(_, mode)| mode);
        let staged = match preview.index {
            Some((id, 0o100644 | 0o100755)) => committed::blob_id(&repo, id).map_err(|_| BAD)?,
            Some(_) => return Err(DENIED),
            None => Side::Missing,
        };
        let a = if row["staged"] == true {
            let (left, mode) = match preview.head {
                Some(head) => {
                    let file = path(old)?;
                    let side = committed::blob(&repo, head, file).map_err(|_| BAD)?;
                    let mode = if matches!(side, Side::Missing) {
                        None
                    } else {
                        Some(
                            repo.find_commit(head)
                                .and_then(|c| c.tree())
                                .and_then(|t| t.get_path(file))
                                .map_err(|_| BAD)?
                                .filemode() as u32,
                        )
                    };
                    (side, mode)
                }
                None => (Side::Missing, None),
            };
            patch(old, name, &left, &staged, mode, index_mode)?
        } else {
            String::new()
        };
        let b = if row["unstaged"] == true {
            let work = match preview.working {
                None => Side::Missing,
                Some(bytes) if bytes.len() > committed::MAX_BLOB => return Err(LARGE),
                Some(bytes) if bytes.contains(&0) => Side::Binary,
                Some(bytes) => std::str::from_utf8(&bytes)
                    .map(|text| Side::Text(text.into()))
                    .unwrap_or(Side::Binary),
            };
            patch(name, name, &staged, &work, index_mode, preview.working_mode)?
        } else {
            String::new()
        };
        Ok(truncate(if a.is_empty() {
            b
        } else if b.is_empty() {
            a
        } else {
            format!(
                "=== Staged (will be committed) ===\n{}\n\n=== Unstaged (not in commit) ===\n{}",
                a.trim_end(),
                b.trim_end()
            )
        }))
    }
}
