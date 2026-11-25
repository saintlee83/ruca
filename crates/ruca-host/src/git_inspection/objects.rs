use super::{Answer, BAD, Fault, INVALID, MAX_BLOB, head_id, oid, path};
use git2::{Oid, Repository};
use serde_json::{Value, json};
use std::path::Path;

use ruca_workspace::index::committed::{self, Side};

fn blob(repo: &Repository, commit: Oid, name: &Path) -> Result<Side, Fault> {
    committed::blob(repo, commit, name).map_err(|_| BAD)
}
fn blob_id(repo: &Repository, id: Oid) -> Result<Side, Fault> {
    committed::blob_id(repo, id).map_err(|_| BAD)
}
pub(super) fn commit_diff(repo: &Repository, p: &Value) -> Answer {
    let commit = oid(repo, p["commitOid"].as_str().ok_or(INVALID)?)?;
    let parent = p
        .get("parentOid")
        .filter(|v| !v.is_null())
        .map(|v| oid(repo, v.as_str().ok_or(INVALID)?))
        .transpose()?;
    if let Some(parent) = parent
        && !repo
            .find_commit(commit)
            .map_err(|_| BAD)?
            .parent_ids()
            .any(|id| id == parent)
    {
        return Err(INVALID);
    }
    file_diff(repo, p, parent, commit)
}

/// A staged row compares HEAD with stage zero at the new name. An unstaged
/// row falls back to HEAD only when the index has no entry for that path.
pub(super) fn working_diff(
    repo: &Repository,
    p: &Value,
    working_file: impl FnOnce(&str) -> Result<Option<Vec<u8>>, Fault>,
) -> Answer {
    let name = p["filePath"].as_str().ok_or(INVALID)?;
    let file = path(name)?;
    let old = p
        .get("oldPath")
        .map(|v| path(v.as_str().ok_or(INVALID)?))
        .transpose()?
        .unwrap_or(file);
    let staged = p["staged"].as_bool().ok_or(INVALID)?;
    let compare_head = p
        .get("compareAgainstHead")
        .map(|v| v.as_bool().ok_or(INVALID))
        .transpose()?
        .unwrap_or(false);
    let from_head = |path: &Path| match head_id(repo)? {
        Some(head) => blob(repo, head, path),
        None => Ok(Side::Missing),
    };
    let index = repo.index().map_err(|_| BAD)?;
    // A gitlink represents another repository even when the submodule is uninitialized.
    if file
        .ancestors()
        .skip(1)
        .take_while(|p| !p.as_os_str().is_empty())
        .any(|p| index.get_path(p, 0).is_some_and(|e| e.mode == 0o160000))
    {
        return Err(BAD);
    }
    let from_index = || match index.get_path(file, 0) {
        Some(e) if matches!(e.mode, 0o100644 | 0o100755) => blob_id(repo, e.id),
        Some(_) => Err(BAD),
        None if (1..=3).any(|stage| index.get_path(file, stage).is_some()) => Ok(Side::Unmerged),
        None => Ok(Side::Missing),
    };
    if staged {
        return working_result(from_head(old)?, from_index()?);
    }
    let right = match working_file(name)? {
        None => Side::Missing,
        Some(bytes) if bytes.len() > MAX_BLOB => Side::Large,
        Some(bytes)
            if bytes.contains(&0)
                || crate::files::binary_extension(name.rsplit('/').next().unwrap_or(name)) =>
        {
            Side::Binary
        }
        Some(bytes) => String::from_utf8(bytes)
            .map(Side::Text)
            .unwrap_or(Side::Binary),
    };
    let left = if compare_head {
        from_head(file)?
    } else {
        match from_index()? {
            Side::Missing => from_head(file)?,
            side => side,
        }
    };
    working_result(left, right)
}

fn working_result(left: Side, right: Side) -> Answer {
    const LINES: usize = 120_000;
    let line_count = |s: &str| {
        usize::from(!s.is_empty()) + s.bytes().filter(|b| *b == b'\n').take(LINES).count()
    };
    if !left.binary() && !right.binary() {
        let old = line_count(left.content());
        let new = line_count(right.content());
        if old > LINES || new > LINES {
            let chars =
                left.content().encode_utf16().count() + right.content().encode_utf16().count();
            return Ok(json!({
                "kind":"text", "originalContent":"", "modifiedContent":"",
                "originalIsBinary":false, "modifiedIsBinary":false,
                "largeDiffRenderLimit":{
                    "limited": true, "reason": "line-count", "characterCount": chars,
                    "lineCounts": {"original":old, "modified":new},
                    "lineCountsAreMinimum": {"original": old > LINES, "modified": new > LINES},
                    "limits": {"maxLinesPerSide":LINES,"maxCombinedCharacters":6_000_000}
                }
            }));
        }
    }
    diff_result(left, right)
}

pub(super) fn branch_diff(repo: &Repository, p: &Value) -> Answer {
    let pair = &p["compare"];
    let base = oid(repo, pair["mergeBase"].as_str().ok_or(INVALID)?)?;
    let head = oid(repo, pair["headOid"].as_str().ok_or(INVALID)?)?;
    if base != head && !repo.graph_descendant_of(head, base).map_err(|_| BAD)? {
        return Err(INVALID);
    }
    file_diff(repo, p, Some(base), head)
}

fn file_diff(repo: &Repository, p: &Value, base: Option<Oid>, head: Oid) -> Answer {
    let file = path(p["filePath"].as_str().ok_or(INVALID)?)?;
    let old = p
        .get("oldPath")
        .map(|v| path(v.as_str().ok_or(INVALID)?))
        .transpose()?
        .unwrap_or(file);
    let right = blob(repo, head, file)?;
    let left = match base {
        Some(id) => blob(repo, id, old)?,
        None => Side::Missing,
    };
    diff_result(left, right)
}

fn diff_result(left: Side, right: Side) -> Answer {
    let mut result = json!({"kind":if left.binary()||right.binary(){"binary"}else{"text"},"originalContent":left.content(),"modifiedContent":right.content(),"originalIsBinary":left.binary(),"modifiedIsBinary":right.binary()});
    if matches!(left, Side::Large) || matches!(right, Side::Large) {
        result["tooLarge"] = true.into();
    }
    if left.binary() && matches!(right, Side::Missing) {
        result["modifiedDeleted"] = true.into();
    }
    Ok(result)
}
pub(super) fn blame(repo: &Repository, p: &Value) -> Answer {
    let file = path(p["filePath"].as_str().ok_or(INVALID)?)?;
    let known = p
        .get("knownHeadOid")
        .map(|v| v.as_str().ok_or(INVALID))
        .transpose()?;
    committed::blame(repo, file, known).map_err(|_| INVALID)
}
