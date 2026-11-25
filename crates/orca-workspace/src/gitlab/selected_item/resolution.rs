//! GitLab resolves a whole discussion. Re-read the selected MR and thread before a write
//! and establish the final state with a GET even when the PUT response was lost.
use super::{Binding, GitLab, Method, Resource, Value, invalid, io};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

type Notes = BTreeMap<u64, Option<bool>>;

fn notes(row: &Value, discussion: &str, project: u64, mr: u64, iid: u64) -> io::Result<Notes> {
    if row["id"] != discussion || row["individual_note"] != false {
        return Err(invalid(
            "GitLab returned a different discussion or a standalone note",
        ));
    }
    let rows = row["notes"]
        .as_array()
        .filter(|a| a.len() <= 1000)
        .ok_or_else(|| invalid("Invalid GitLab discussion notes"))?;
    let mut seen = Notes::new();
    for n in rows {
        if n["noteable_id"] != mr
            || n["noteable_type"] != "MergeRequest"
            || (!n["project_id"].is_null() && n["project_id"] != project)
            || (!n["noteable_iid"].is_null() && n["noteable_iid"] != iid)
        {
            return Err(invalid("GitLab returned notes from another merge request"));
        }
        let id = n["id"]
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or_else(|| invalid("Invalid GitLab note identifier"))?;
        let state = match n["resolvable"].as_bool() {
            Some(true) => Some(
                n["resolved"]
                    .as_bool()
                    .ok_or_else(|| invalid("Invalid GitLab resolution state"))?,
            ),
            Some(false) => None,
            None => return Err(invalid("Unknown GitLab discussion type")),
        };
        if seen.insert(id, state).is_some() {
            return Err(invalid("Duplicate GitLab note identifier"));
        }
    }
    if !seen.values().any(Option::is_some) {
        return Err(invalid("GitLab discussion is not resolvable"));
    }
    Ok(seen)
}

impl Binding {
    pub fn resolve_discussion(
        &self,
        project: u64,
        iid: u64,
        discussion: &str,
        resolved: bool,
        check: impl Fn() -> io::Result<()>,
    ) -> io::Result<()> {
        self.0
            .api
            .resolve_checked(project, iid, discussion, resolved, check)
            .map(|_| ())
    }
}

impl GitLab {
    pub fn owner_resolve_discussion(
        &mut self,
        selector: &str,
        discussion: &str,
        resolved: bool,
    ) -> io::Result<Value> {
        let iid = self.iid(Resource::MergeRequest, selector)?;
        let project = self.project_id()?;
        self.base
            .path_segments_mut()
            .unwrap()
            .pop()
            .push(&project.to_string());
        self.resolve_checked(project, iid, discussion, resolved, || Ok(()))
    }
    fn resolve_checked(
        &self,
        project: u64,
        iid: u64,
        discussion: &str,
        resolved: bool,
        check: impl Fn() -> io::Result<()>,
    ) -> io::Result<Value> {
        let discussion = discussion.trim();
        super::super::discussion_id(discussion)?;
        let until = Instant::now() + Duration::from_secs(75);
        let guard = || {
            if Instant::now() >= until {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "GitLab operation timed out",
                ));
            }
            check()
        };
        let number = iid.to_string();
        let thread = ["merge_requests", &number, "discussions", discussion];
        let selected = || {
            guard()?;
            if self.project_id()? != project {
                return Err(invalid("Selected GitLab project changed"));
            }
            guard()?;
            let mr = self.object(Method::GET, &["merge_requests", &number], None)?;
            self.card(&mr, project, Resource::MergeRequest, iid)?;
            let sha = mr["sha"]
                .as_str()
                .filter(|s| crate::github::checks::valid_check_head(s))
                .ok_or_else(|| invalid("Cannot verify the GitLab merge request head"))?;
            if !mr["diff_refs"]["head_sha"].is_null() && mr["diff_refs"]["head_sha"] != sha {
                return Err(invalid("GitLab merge request head changed"));
            }
            Ok((mr["id"].as_u64().unwrap(), sha.to_owned()))
        };
        let expected = selected()?;
        let read = || {
            guard()?;
            let row = self.object(Method::GET, &thread, None)?;
            let states = notes(&row, discussion, project, expected.0, iid)?;
            Ok::<_, io::Error>((row, states))
        };
        let changed =
            || invalid("GitLab discussion or merge request changed. Refresh before retrying.");
        let (_, before) = read()?;
        if selected()? != expected {
            return Err(changed());
        }
        let (row, current) = read()?;
        guard()?;
        if current != before {
            return Err(changed());
        }
        let desired = |states: &Notes| states.values().flatten().all(|v| *v == resolved);
        if desired(&current) {
            return Ok(row);
        }
        // GitLab has no compare-and-swap option on this endpoint. Send exactly one PUT.
        let sent = self.resolve(&number, discussion, resolved);
        if let Err(e) = &sent
            && matches!(
                e.kind(),
                io::ErrorKind::PermissionDenied
                    | io::ErrorKind::InvalidInput
                    | io::ErrorKind::NotFound
                    | io::ErrorKind::AlreadyExists
            )
        {
            return sent;
        }
        let (row, after) = read()?;
        if selected()? != expected
            || !current.keys().eq(after.keys())
            || !desired(&after)
            || !current
                .values()
                .zip(after.values())
                .all(|(a, b)| a.is_some() == b.is_some())
        {
            return Err(sent.err().unwrap_or_else(changed));
        }
        guard()?;
        Ok(row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn requires_a_resolvable_thread_of_distinct_notes_on_the_selected_mr() {
        let note = json!({"id":51,"noteable_id":70,"noteable_type":"MergeRequest","noteable_iid":null,"project_id":18,"resolvable":true,"resolved":false});
        let mut row = json!({"id":"thread","individual_note":false,"notes":[note.clone()]});
        let check = |r: &Value| notes(r, "thread", 18, 70, 1);
        assert_eq!(check(&row).unwrap().get(&51), Some(&Some(false)));
        for (key, bad) in [
            ("id", json!(0)),
            ("noteable_id", json!(71)),
            ("noteable_iid", json!(2)),
            ("noteable_type", json!("Issue")),
            ("project_id", json!(19)),
            ("resolvable", json!(false)),
            ("resolved", Value::Null),
        ] {
            let mut wrong = row.clone();
            wrong["notes"][0][key] = bad;
            assert!(check(&wrong).is_err());
        }
        row["notes"].as_array_mut().unwrap().push(note);
        assert!(check(&row).is_err());
    }
}
