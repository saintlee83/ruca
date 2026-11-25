use super::{Account, DOCUMENT, Store, Value, fields, invalid, io, json, uuid};
use crate::{
    linear::shared_views::TeamRead,
    references::{CurrentLinearIssue, Reference},
};
use std::{
    collections::BTreeSet,
    fs::File,
    time::{Duration, Instant},
};

enum StateTarget<'a> {
    Id(&'a str),
    Current {
        link: &'a CurrentLinearIssue,
        approved: &'a BTreeSet<(String, String)>,
    },
}

impl StateTarget<'_> {
    fn lookup(&self) -> &str {
        match self {
            Self::Id(id) => id,
            Self::Current { link, .. } => &link.identifier,
        }
    }

    fn permits(&self, account: &str, org: &Value, row: &Value) -> bool {
        let Some(id) = row["id"].as_str().filter(|id| uuid(id)) else {
            return false;
        };
        match self {
            Self::Id(expected) => id == *expected,
            Self::Current { link, approved } => {
                if !approved.contains(&(account.to_owned(), id.to_owned()))
                    || !org["urlKey"]
                        .as_str()
                        .is_some_and(|s| s.eq_ignore_ascii_case(&link.organization_url_key))
                    || !row["identifier"]
                        .as_str()
                        .is_some_and(|s| s.eq_ignore_ascii_case(&link.identifier))
                {
                    return false;
                }
                let Some(url) = row["url"]
                    .as_str()
                    .and_then(|s| reqwest::Url::parse(s).ok())
                else {
                    return false;
                };
                if url.scheme() != "https"
                    || url.host_str() != Some("linear.app")
                    || url.port().is_some()
                {
                    return false;
                }
                let Some(parsed) = Reference::parse(url.as_str()).ok() else {
                    return false;
                };
                parsed.provider == "linear"
                    && parsed.identifier.as_ref() == Some(&link.identifier)
                    && url
                        .path_segments()
                        .and_then(|mut p| p.next())
                        .is_some_and(|s| s.eq_ignore_ascii_case(&link.organization_url_key))
            }
        }
    }
}

fn resolve<'a>(states: &'a [Value], to: &str) -> io::Result<&'a Value> {
    let to = to.to_lowercase();
    let matches = |v: &Value| v.as_str().is_some_and(|s| s.to_lowercase() == to);
    states
        .iter()
        .find(|s| matches(&s["id"]) || matches(&s["name"]))
        .or_else(|| states.iter().find(|s| matches(&s["type"])))
        .ok_or(io::ErrorKind::NotFound.into())
}

impl Account {
    pub fn set_issue_state(&self, store: &Store, issue: &str, to: &str) -> io::Result<Value> {
        self.change_state(store, StateTarget::Id(issue), to, || Ok(None))
    }

    pub fn set_linked_issue_state(
        &self,
        store: &Store,
        link: &CurrentLinearIssue,
        approved: &BTreeSet<(String, String)>,
        to: &str,
        hold: impl FnOnce() -> io::Result<File>,
    ) -> io::Result<Value> {
        self.change_state(store, StateTarget::Current { link, approved }, to, || {
            hold().map(Some)
        })
    }

    fn change_state(
        &self,
        store: &Store,
        target: StateTarget<'_>,
        to: &str,
        hold: impl FnOnce() -> io::Result<Option<File>>,
    ) -> io::Result<Value> {
        let start = Instant::now();
        self.with_client(store, |client| {
            let read = |selector: &str, expected: Option<&str>| {
                let mut data =
                    client.request(DOCUMENT, "IssueStateTarget", json!({"id":selector}))?;
                let row = data["issue"].take();
                let org = self.organization(&data)?;
                if !target.permits(&self.name, org, &row)
                    || expected.is_some_and(|id| row["id"] != id)
                    || !row["team"]["id"].as_str().is_some_and(uuid)
                {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                if !row["identifier"].is_string()
                    || !row["url"].is_string()
                    || !row["state"]["id"].as_str().is_some_and(uuid)
                    || !row["state"]["name"].is_string()
                {
                    return Err(invalid("Incomplete Linear issue state"));
                }
                Ok(row)
            };
            let initial = read(target.lookup(), None)?;
            let issue = initial["id"].as_str().unwrap();
            let team = initial["team"]["id"].as_str().unwrap();
            let states = self.fetch_teams(client, TeamRead::States(team))?;
            let state = resolve(&states, to)?;
            let id = state["id"].as_str().unwrap();
            let row = read(issue, Some(issue))?;
            if row["team"]["id"] != team {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let already = row["state"]["id"] == id;
            let result = json!({
                "issue":fields(&row, &["id","identifier","url"]),
                "state":fields(state, &["id","name","type"]),
                "previousState":fields(&row["state"], &["id","name"]),
                "meta":{"workspaceId":self.workspace,"alreadyInState":already}
            });
            if client.authorization.to_str().is_ok_and(|token| {
                [
                    &row["url"],
                    &row["identifier"],
                    &row["state"]["name"],
                    &state["name"],
                    &state["type"],
                ]
                .iter()
                .any(|v| v.as_str().is_some_and(|s| s.contains(token)))
            }) {
                return Err(invalid("Unexpected credential in Linear response"));
            }
            // Keep a context-derived selection stable across the irreversible request.
            let _selection = hold()?;
            if !already {
                self.check(store)?;
                // Leave time for the mutation and a confirming read in the 180-second CLI request.
                if start.elapsed() >= Duration::from_secs(110) {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "Linear state preflight expired",
                    ));
                }
                if client.update_state_id(issue, id).is_err() {
                    let after = read(issue, Some(issue))?;
                    if after["team"]["id"] != team || after["state"]["id"] != id {
                        return Err(io::Error::other("Linear did not confirm the state change"));
                    }
                }
            }
            Ok(result)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn context_requires_the_approved_uuid_and_matching_issue_url() {
        let id = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
        let approved = BTreeSet::from([("team".into(), id.into())]);
        let link = CurrentLinearIssue {
            identifier: "QA-2".into(),
            organization_url_key: "org".into(),
            workspace_id: None,
        };
        let target = StateTarget::Current {
            link: &link,
            approved: &approved,
        };
        let org = json!({"urlKey":"org"});
        let row =
            json!({"id":id,"identifier":"QA-2","url":"https://linear.app/org/issue/QA-2/title"});
        assert!(target.permits("team", &org, &row));
        assert!(!target.permits("another", &org, &row));
        assert!(!target.permits("team", &json!({"urlKey":"other"}), &row));
        for (field, value) in [
            ("id", "bbbbbbbb-cccc-4ddd-8eee-ffffffffffff"),
            ("identifier", "QA-3"),
            ("url", "https://linear.app/other/issue/QA-2"),
            ("url", "https://linear.app/org/issue/QA-3"),
            ("url", "https://linear.app:8042/org/issue/QA-2"),
            ("url", "https://unrelated.invalid/org/issue/QA-2"),
        ] {
            let mut changed = row.clone();
            changed[field] = value.into();
            assert!(!target.permits("team", &org, &changed));
        }
    }
    #[test]
    fn explicit_workflow_name_precedes_lifecycle_and_uses_unicode_case() {
        let rows = [
            json!({"id":"one","name":"Working","type":"started"}),
            json!({"id":"two","name":"Started","type":"completed"}),
            json!({"id":"three","name":"Étude","type":"started"}),
        ];
        for (input, want) in [
            ("STARTED", "two"),
            ("COMPLETED", "two"),
            ("éTUDE", "three"),
            ("ONE", "one"),
        ] {
            assert_eq!(resolve(&rows, input).unwrap()["id"], want);
        }
        assert_eq!(
            resolve(&rows, "missing").unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }
}
