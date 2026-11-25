use super::{Account, DOCUMENT, Store, Value, fields, invalid, io, json, uuid};
use crate::linear::shared_views::TeamRead;
use std::time::{Duration, Instant};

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
        let start = Instant::now();
        self.with_client(store, |client| {
            let read = || {
                let mut data = client.request(DOCUMENT, "IssueStateTarget", json!({"id":issue}))?;
                self.organization(&data)?;
                let row = data["issue"].take();
                if row["id"] != issue || !row["team"]["id"].as_str().is_some_and(uuid) {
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
            let initial = read()?;
            let team = initial["team"]["id"].as_str().unwrap();
            let states = self.fetch_teams(client, TeamRead::States(team))?;
            let state = resolve(&states, to)?;
            let id = state["id"].as_str().unwrap();
            let row = read()?;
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
                    let after = read()?;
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
