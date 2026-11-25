//! Verify a new-side added line in the selected live merge request before publishing.
use super::{Binding, GitLab, NoteTarget, Resource, Value, id, invalid, io, validate_comment};
use crate::gitlab::Position;
use std::time::{Duration, Instant};

fn range(value: &str, sign: char) -> Option<(u32, u32)> {
    let value = value.strip_prefix(sign)?;
    let (start, count) = value.split_once(',').unwrap_or((value, "1"));
    let decimal = |s: &str| {
        if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) {
            s.parse::<u32>().ok()
        } else {
            None
        }
    };
    let (start, count) = (decimal(start)?, decimal(count)?);
    start.checked_add(count)?;
    (start > 0 || count == 0).then_some((start, count))
}
/// GitLab accepts new_line alone for additions. Context and removals require different wire fields.
fn added_line(patch: &str, requested: u32) -> bool {
    fn parse(patch: &str, line: u32) -> Option<bool> {
        let mut rows = patch.lines().peekable();
        // Some servers include the standard file metadata before the hunk headers.
        while rows.peek().is_some_and(|line| {
            [
                "diff --git ",
                "index ",
                "--- ",
                "+++ ",
                "old mode ",
                "new mode ",
                "new file mode ",
                "deleted file mode ",
                "similarity index ",
                "rename from ",
                "rename to ",
            ]
            .iter()
            .any(|prefix| line.starts_with(prefix))
        }) {
            rows.next();
        }
        let mut found = false;
        let mut old_end = 0;
        let mut new_end = 0;
        while let Some(header) = rows.next() {
            let limits = header.strip_prefix("@@ ")?.split_once(" @@")?.0;
            let (old, new) = limits.split_once(' ')?;
            let (old_at, mut old_left) = range(old, '-')?;
            let (mut new_at, mut new_left) = range(new, '+')?;
            if old_at < old_end || new_at < new_end {
                return None;
            }
            old_end = old_at + old_left;
            new_end = new_at + new_left;
            while old_left > 0 || new_left > 0 {
                let row = rows.next()?;
                match row.as_bytes().first()? {
                    b' ' => {
                        old_left = old_left.checked_sub(1)?;
                        new_left = new_left.checked_sub(1)?;
                        new_at += 1;
                    }
                    b'-' => {
                        old_left = old_left.checked_sub(1)?;
                    }
                    b'+' => {
                        new_left = new_left.checked_sub(1)?;
                        found |= new_at == line;
                        new_at += 1;
                    }
                    _ => return None,
                }
                if rows.peek() == Some(&r"\ No newline at end of file") {
                    rows.next();
                }
            }
        }
        Some(found)
    }
    parse(patch, requested) == Some(true)
}
fn same_refs(mr: &Value, expected: &Value) -> bool {
    mr["sha"] == expected["head_sha"]
        && ["head_sha", "start_sha", "base_sha"]
            .iter()
            .all(|k| mr["diff_refs"][k] == expected[k])
}
fn selected_file(rows: &[Value], p: &Position) -> io::Result<()> {
    let old = p.old_path.as_deref().unwrap_or(&p.new_path);
    let mut hits = rows.iter().filter(|v| v["new_path"] == p.new_path);
    let valid = hits.next().is_some_and(|v| {
        v["old_path"] == old
            && v["deleted_file"] != true
            && v["too_large"] != true
            && v["collapsed"] != true
            && v["diff"]
                .as_str()
                .is_some_and(|t| added_line(t, p.new_line))
    });
    if !valid || hits.next().is_some() {
        return Err(invalid(
            "Cannot confirm an added line at this GitLab diff position",
        ));
    }
    Ok(())
}
impl Binding {
    pub fn add_inline_note(
        &self,
        project: u64,
        iid: u64,
        text: &str,
        p: Position,
        guard: impl Fn() -> io::Result<()>,
    ) -> io::Result<Value> {
        self.0.api.add_verified_inline(project, iid, text, p, guard)
    }
}
impl GitLab {
    pub fn owner_add_inline(
        &mut self,
        selector: &str,
        text: &str,
        p: Position,
    ) -> io::Result<Value> {
        let iid = self.iid(Resource::MergeRequest, selector)?;
        let project = self.project_id()?;
        self.base
            .path_segments_mut()
            .unwrap()
            .pop()
            .push(&project.to_string());
        self.add_verified_inline(project, iid, text, p, || Ok(()))
    }
    fn add_verified_inline(
        &self,
        project: u64,
        iid: u64,
        text: &str,
        p: Position,
        check: impl Fn() -> io::Result<()>,
    ) -> io::Result<Value> {
        let text = text.trim();
        validate_comment(text)?;
        let position = p.fields()?;
        let deadline = Instant::now() + Duration::from_secs(60);
        let guard = || {
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "GitLab inline position preflight expired",
                ));
            }
            check()
        };
        let mr = self.checked_mr(project, iid, &guard)?;
        if !same_refs(&mr, &position) {
            return Err(invalid("The GitLab merge request diff has changed"));
        }
        let parent = id(&mr["id"])?;
        guard()?;
        let files = self.item_pages(&["merge_requests", &iid.to_string(), "diffs"], deadline)?;
        selected_file(&files, &p)?;
        guard()?;
        let viewer = self.test_connection()?;
        id(&viewer["id"])?;
        let latest = self.checked_mr(project, iid, &guard)?;
        if latest["id"] != parent || !same_refs(&latest, &position) {
            return Err(invalid("The selected GitLab diff changed before posting"));
        }
        guard()?;
        let thread = self.discuss(&iid.to_string(), text, Some(p))?;
        check()?;
        let thread_id = thread["id"]
            .as_str()
            .ok_or_else(|| invalid("Missing GitLab discussion ID"))?;
        crate::gitlab::discussion_id(thread_id)?;
        let notes = thread["notes"]
            .as_array()
            .filter(|rows| rows.len() == 1)
            .ok_or_else(|| invalid("Missing GitLab diff note receipt"))?;
        let note = &notes[0];
        let returned = &note["position"];
        if thread["individual_note"] != false
            || note["resolvable"] != true
            || note["resolved"] != false
            || !returned["old_line"].is_null()
            || position
                .as_object()
                .unwrap()
                .iter()
                .any(|(key, v)| &returned[key] != v)
        {
            return Err(invalid("GitLab confirmed another discussion position"));
        }
        let target = NoteTarget {
            project,
            item: parent,
            iid,
            resource: Resource::MergeRequest,
        };
        let mut receipt = target.receipt(note, &viewer, text)?;
        let result = &mut receipt["comment"];
        result["threadId"] = thread_id.into();
        result["isResolved"] = false.into();
        result["path"] = position["new_path"].clone();
        result["line"] = position["new_line"].clone();
        // One last numeric-parent read detects a head or move that raced the POST.
        // The provider may already have stored a comment, so a mismatch remains uncertain.
        check()?;
        let latest = self.object(
            reqwest::Method::GET,
            &["merge_requests", &iid.to_string()],
            None,
        )?;
        self.card(&latest, project, Resource::MergeRequest, iid)?;
        if latest["id"] != parent || !same_refs(&latest, &position) {
            return Err(invalid("GitLab diff changed after posting"));
        }
        check()?;
        Ok(receipt)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn added_lines_respect_hunk_counts_and_no_newline_marker() {
        let patch = "@@ -1,2 +1,3 @@ label\n same\n-old\n+++actual added text\n+new\n\\ No newline at end of file\n@@ -7 +8 @@\n-old\n+yes\n";
        assert!(added_line(
            &format!("diff --git a/old b/new\n--- a/old\n+++ b/new\n{patch}"),
            8
        ));
        for line in [2, 3, 8] {
            assert!(added_line(patch, line));
        }
        for line in [1, 4, 7, 9] {
            assert!(!added_line(patch, line));
        }
        for bad in [
            "@@ -1 +1 @@\n-old\n+new\n+extra\n",
            "@@ -1 +1,2 @@\n-old\n+new\n",
            "@@ -1 +1 @@\n-old\n+new\n@@ -1 +1 @@\n-one\n+two\n",
            "@@ -0,0 +4294967295 @@\n+item\n",
        ] {
            assert!(!added_line(bad, 1));
        }
    }
}
