//! The files of a pull request, and the diff of one that GitHub leaves out of their list.

use super::Revision;
use crate::{
    Changes,
    changes::bounded_output,
    comparison::{
        self, file,
        picture::Side,
        whole::{File, Kind},
    },
    git,
    github::{checks, read_json, request, token},
    invalid,
};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use reqwest::Method;
use serde_json::Value;
use std::{
    fs,
    io::{self, Read},
    path::Path,
    sync::Arc,
};

/// The most of either version that is taken from GitHub to compare them.
const LARGEST: u64 = 16 * 1024 * 1024;
const SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// A row of GitHub's list. Its record begins with GitHub's word for the change.
pub fn listed(row: &Value) -> Option<File> {
    let text = |name: &str| row[name].as_str();
    let count = |name: &str| Some(u32::try_from(row[name].as_u64()?).unwrap_or(u32::MAX));
    let words = ["status", "sha"].map(|name| text(name).unwrap_or_default());
    Some(File {
        path: text("filename")?.to_owned(),
        old_path: text("previous_filename").map(str::to_owned),
        kind: Kind::Tracked,
        lines: count("additions").zip(count("deletions")),
        size: None,
        record: words.join(" "),
        written: None,
        patch: text("patch").filter(|s| !s.is_empty()).map(Arc::from),
    })
}

/// Everything from the first hunk on, which is what GitHub calls a patch.
fn hunks(text: &str) -> &str {
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        if line.starts_with("@@ ") || line.starts_with("Binary files ") {
            return &text[at..];
        }
        at += line.len();
    }
    ""
}

/// The changes between two versions that no repository here has. Git needs one, so they get
/// one of their own, where no setting or attribute of the workspace changes a byte of them.
/// `objects` are those that GitHub names for them, where there is one.
fn compared(versions: [&[u8]; 2], objects: [Option<&str>; 2]) -> io::Result<Changes> {
    let dir = tempfile::tempdir()?;
    let run = |args: &[&str]| {
        let mut git = comparison::command(dir.path());
        // The IDs of GitHub's objects, whatever new repositories get here.
        git.env("GIT_DEFAULT_HASH", "sha1").args(args);
        git::checked(git.output()?)
    };
    // Not a bare one, which Git can be set to refuse.
    run(&["init", "--quiet", "--template="])?;
    for (name, bytes) in ["old", "new"].into_iter().zip(versions) {
        fs::write(dir.path().join(name), bytes)?;
    }
    let ids = run(&["hash-object", "-w", "--no-filters", "old", "new"])?;
    let ids = String::from_utf8_lossy(&ids);
    let mut named = ids.split_whitespace().zip(objects);
    if named.any(|(id, object)| object.is_some_and(|object| object != id)) {
        // For a link GitHub sends the file it leads to, for a submodule a description.
        return Err(invalid(
            "GitHub did not send this file as it is in the pull request, as happens with links and submodules. Open the files on GitHub to see its changes.",
        ));
    }
    let mut git = comparison::command(dir.path());
    git.args(["diff", "--no-ext-diff", "--no-textconv", "--no-color"]);
    file::around(&mut git).args(ids.split_whitespace());
    bounded_output(git)
}

impl Revision {
    /// Both versions of a changed picture, as far as there was one.
    pub fn picture(&self, file: &File) -> [Option<Side>; 2] {
        let side = |base: Option<&String>, path: &str| Side::Pull {
            base: base.cloned(),
            head: self.head.clone(),
            path: path.to_owned(),
        };
        let old = file.old_path.as_ref().unwrap_or(&file.path);
        [
            (!file.record.starts_with("added ")).then(|| side(Some(&self.base), old)),
            (!file.record.starts_with("removed ")).then(|| side(None, &file.path)),
        ]
    }

    /// The patch GitHub lists for a file. One that it left out comes from the commits on this
    /// computer, and from GitHub if they are not here.
    pub fn file_patch(&self, worktree: &Path, file: &File) -> io::Result<Changes> {
        if let Some(patch) = &file.patch {
            let end = if patch.ends_with('\n') { "" } else { "\n" };
            return Ok(Changes {
                text: format!("{patch}{end}"),
                truncated: false,
            });
        }
        let commits = [self.base.as_str(), &self.head];
        let here = file::pull(worktree, commits, &file.path, file.old_path.as_deref());
        let mut changes = match here {
            Ok(changes) if !hunks(&changes.text).is_empty() => changes,
            _ => self.fetch_patch(&self.address(worktree)?, token(worktree)?.as_deref(), file)?,
        };
        changes.text = hunks(&changes.text).to_owned();
        Ok(changes)
    }

    fn fetch_patch(&self, base: &str, token: Option<&str>, file: &File) -> io::Result<Changes> {
        let contents = |commit: &str, path: &str, accept: &str| {
            // Such a part would lead to another address.
            if path.split('/').any(|part| matches!(part, "" | "." | "..")) {
                return Err(invalid("GitHub returned a file path that is not valid."));
            }
            let path: Vec<String> = (path.split('/'))
                .map(|part| utf8_percent_encode(part, SEGMENT).to_string())
                .collect();
            let suffix = format!("/contents/{}?ref={commit}", path.join("/"));
            request(Method::GET, base, &suffix, accept, None, token)
        };
        let read = |commit: &str, path: &str| {
            let reply = contents(commit, path, "application/vnd.github.raw+json")?;
            let mut bytes = vec![];
            reply.take(LARGEST + 1).read_to_end(&mut bytes)?;
            if bytes.len() as u64 > LARGEST {
                return Err(invalid(
                    "This file is over 16 MiB, too large to compare here. Open the files on GitHub.",
                ));
            }
            Ok(bytes)
        };
        let (old, was) = if file.record.starts_with("added ") {
            (vec![], None)
        } else {
            // The second page of the commits, as the first would carry the changed files too.
            let suffix = format!("/compare/{}...{}?per_page=1&page=2", self.base, self.head);
            let json = "application/vnd.github+json";
            let compared: Value =
                read_json(request(Method::GET, base, &suffix, json, None, token)?)?;
            let left = compared["merge_base_commit"]["sha"].as_str();
            let left = left
                .filter(|sha| checks::valid_check_head(sha))
                .ok_or_else(|| {
                    invalid("GitHub did not say where the pull request left its base branch.")
                })?;
            let path = file.old_path.as_ref().unwrap_or(&file.path);
            // Of a link this names the link itself, though the text is that of its file.
            let object = contents(left, path, "application/vnd.github.object+json")?;
            let object: Value = read_json(object)?;
            let id = object["sha"].as_str().unwrap_or_default().to_owned();
            (read(left, path)?, Some(id))
        };
        if file.record.starts_with("removed ") {
            return compared([&old, &[]], [was.as_deref(), None]);
        }
        let new = read(&self.head, &file.path)?;
        let listed = file.record.split(' ').next_back();
        let listed = listed.filter(|id| id.len() == 40);
        compared([&old, &new], [was.as_deref(), listed])
    }
}

#[cfg(test)]
mod tests;
