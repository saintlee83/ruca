//! Bounded local Git object reads shared by the owner CLI and a pinned runtime Git grant.
use crate::invalid;
use git2::{ErrorCode, ObjectType, Oid, Repository, RepositoryOpenFlags};
use serde_json::{Value, json};
use std::{collections::HashMap, io, path::Path};
pub const MAX_BLOB: usize = 256 * 1024;
const MAX_RANGES: usize = 2000;
pub enum Side {
    Missing,
    Unmerged,
    Text(String),
    Binary,
    Large,
}
impl Side {
    pub fn content(&self) -> &str {
        if let Self::Text(s) = self { s } else { "" }
    }
    pub fn binary(&self) -> bool {
        matches!(self, Self::Large | Self::Binary)
    }
}
pub fn blob(repo: &Repository, commit: Oid, name: &Path) -> Result<Side, git2::Error> {
    let tree = repo.find_commit(commit).and_then(|c| c.tree())?;
    let entry = match tree.get_path(name) {
        Err(e) if e.code() == ErrorCode::NotFound => return Ok(Side::Missing),
        v => v?,
    };
    if !matches!(entry.filemode(), 0o100644 | 0o100755) {
        return Err(git2::Error::from_str("Expected a regular Git blob"));
    }
    blob_id(repo, entry.id())
}

pub fn blob_id(repo: &Repository, id: Oid) -> Result<Side, git2::Error> {
    let (size, kind) = repo.odb().and_then(|o| o.read_header(id))?;
    if kind != ObjectType::Blob {
        return Err(git2::Error::from_str("Expected a regular Git blob"));
    }
    if size > MAX_BLOB {
        return Ok(Side::Large);
    }
    let b = repo.find_blob(id)?;
    if b.is_binary() {
        return Ok(Side::Binary);
    }
    Ok(std::str::from_utf8(b.content())
        .map(|s| Side::Text(s.to_owned()))
        .unwrap_or(Side::Binary))
}

pub fn blame_at(worktree: &Path, path: &Path, known: Option<&str>) -> io::Result<Value> {
    let repo = Repository::open_ext(
        worktree,
        RepositoryOpenFlags::NO_SEARCH,
        std::iter::empty::<&Path>(),
    )
    .map_err(io::Error::other)?;
    let selected = crate::canonical_path(worktree)?;
    if repo
        .workdir()
        .map(crate::canonical_path)
        .transpose()?
        .as_ref()
        != Some(&selected)
    {
        return Err(invalid("Choose a registered Git worktree root"));
    }
    let named = crate::spelling::in_index(worktree, &[path])?
        .pop()
        .flatten();
    blame(&repo, named.as_deref().unwrap_or(path), known)
}

/// An invalid selector is an input error. Missing history or local objects have a wire-result kind.
pub fn blame(repo: &Repository, path: &Path, known: Option<&str>) -> io::Result<Value> {
    if !super::literal_path(path)
        || path
            .iter()
            .any(|s| s.to_str().is_none_or(|n| n.eq_ignore_ascii_case(".git")))
    {
        return Err(invalid(
            "Specify a literal path inside the selected worktree",
        ));
    }
    let format = repo.object_format();
    if let Some(hint) = known {
        let id = hint.strip_suffix("+shallow").unwrap_or(hint);
        let expected = if format == git2::ObjectFormat::Sha256 {
            64
        } else {
            40
        };
        if id.len() != expected
            || !id.bytes().all(|c| c.is_ascii_hexdigit())
            || Oid::from_str_ext(id, format).is_err()
        {
            return Err(invalid(
                "The known HEAD must match this repository's object format",
            ));
        }
    }
    let Some(head) = repo
        .head()
        .and_then(|h| h.peel_to_commit())
        .ok()
        .map(|c| c.id())
    else {
        return Ok(json!({"kind":"unavailable"}));
    };
    let baseline = format!("{head}{}", if repo.is_shallow() { "+shallow" } else { "" });
    if known == Some(baseline.as_str()) {
        return Ok(json!({"kind":"unchanged"}));
    }
    let content = match blob(repo, head, path) {
        Ok(Side::Text(s)) => s,
        Ok(Side::Missing) => return Ok(json!({"kind":"untracked"})),
        Ok(Side::Large) => return Ok(json!({"kind":"too-large"})),
        _ => return Ok(json!({"kind":"unavailable"})),
    };
    let mut metadata_bytes = 0usize;
    let mut commits = Vec::new();
    let mut seen = HashMap::new();
    let mut ranges = Vec::new();
    if !content.is_empty() {
        let mut opts = git2::BlameOptions::new();
        opts.newest_commit(head);
        let Ok(hunks) = repo.blame_file(path, Some(&mut opts)) else {
            return Ok(json!({"kind":"unavailable"}));
        };
        if hunks.len() > MAX_RANGES {
            return Ok(json!({"kind":"too-large"}));
        }
        for h in hunks.iter() {
            let id = h.final_commit_id();
            let index = if let Some(index) = seen.get(&id) {
                *index
            } else {
                let Ok(c) = repo.find_commit(id) else {
                    return Ok(json!({"kind":"unavailable"}));
                };
                let sig = c.author();
                let index = commits.len();
                let summary = c.summary().ok().flatten().unwrap_or("");
                metadata_bytes = metadata_bytes
                    .saturating_add(sig.name_bytes().len())
                    .saturating_add(sig.email_bytes().len())
                    .saturating_add(summary.len());
                if metadata_bytes > 1024 * 1024 {
                    return Ok(json!({"kind":"too-large"}));
                }
                commits.push(json!({"oid":id.to_string(),"author":sig.name().unwrap_or(""),"authorEmail":sig.email().unwrap_or(""),"authorTime":sig.when().seconds().saturating_mul(1000),"summary":summary}));
                seen.insert(id, index);
                index
            };
            ranges.extend([h.final_start_line(), h.lines_in_hunk(), index]);
        }
    }
    let report = json!({"kind":"ready","headOid":baseline,"headText":content,"commits":commits,"ranges":ranges});
    if serde_json::to_vec(&report)?.len() > 1024 * 1024 {
        return Ok(json!({"kind":"too-large"}));
    }
    Ok(report)
}
