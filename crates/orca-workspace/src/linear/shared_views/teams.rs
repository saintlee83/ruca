use super::{Account, DOCUMENT, Linear, Store, base, fields, invalid, uuid};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    io,
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
pub enum TeamRead<'a> {
    List,
    States(&'a str),
    Labels(&'a str),
    Members(&'a str),
}

impl Account {
    pub fn teams(&self, store: &Store, read: TeamRead<'_>) -> io::Result<Vec<Value>> {
        self.check(store)?;
        let client = Linear::new(&crate::accounts::required(&self.token_env)?)?;
        let rows = self.fetch_teams(&client, read)?;
        self.check(store)?;
        Ok(rows)
    }

    pub(super) fn fetch_teams(
        &self,
        client: &Linear,
        read: TeamRead<'_>,
    ) -> io::Result<Vec<Value>> {
        let (op, id) = match read {
            TeamRead::List => ("SharedTeams", None),
            TeamRead::States(id) => ("SharedTeamStates", Some(id)),
            TeamRead::Labels(id) => ("SharedTeamLabels", Some(id)),
            TeamRead::Members(id) => ("SharedTeamMembers", Some(id)),
        };
        if id.is_some_and(|id| !uuid(id)) {
            return Err(invalid("Expected a Linear team UUID"));
        }
        let mut vars = json!({"after":null});
        if let Some(id) = id {
            vars["id"] = id.into();
        }
        let started = Instant::now();
        let mut rows = Vec::new();
        let mut cursors = BTreeSet::new();
        let mut ids = BTreeSet::new();
        let mut bytes = 0;
        loop {
            if started.elapsed() >= Duration::from_secs(100) {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let data = client.request(DOCUMENT, op, vars.clone())?;
            let org = self.organization(&data)?;
            let page = if let Some(id) = id {
                if data["team"]["id"] != id {
                    return Err(invalid("Linear returned a different team"));
                }
                &data["team"]["rows"]
            } else {
                &data["teams"]
            };
            let nodes = page["nodes"]
                .as_array()
                .filter(|a| a.len() <= 100)
                .ok_or_else(|| invalid("Invalid Linear team page"))?;
            for node in nodes {
                let id = node["id"]
                    .as_str()
                    .filter(|id| uuid(id))
                    .ok_or_else(|| invalid("Invalid Linear team row ID"))?;
                if !ids.insert(id.to_owned()) {
                    return Err(invalid("Repeated Linear team row"));
                }
                if ids.len() > 16_384 {
                    return Err(io::ErrorKind::FileTooLarge.into());
                }
                if let Some(row) = read.row(node, org)? {
                    bytes += row.to_string().len();
                    if bytes > 3 * 1024 * 1024 {
                        return Err(io::ErrorKind::FileTooLarge.into());
                    }
                    rows.push(row);
                }
            }
            match page["pageInfo"]["hasNextPage"].as_bool() {
                Some(false) => break,
                Some(true) if !nodes.is_empty() => {
                    let cursor = page["pageInfo"]["endCursor"]
                        .as_str()
                        .filter(|s| !s.is_empty() && s.len() <= 2048)
                        .ok_or_else(|| invalid("Invalid Linear team cursor"))?;
                    if !cursors.insert(cursor.to_owned()) {
                        return Err(invalid("Repeated Linear team cursor"));
                    }
                    vars["after"] = cursor.into();
                }
                _ => return Err(invalid("Invalid Linear team pagination")),
            }
        }
        if matches!(read, TeamRead::States(_)) {
            rows.sort_by(|a, b| {
                a["position"]
                    .as_f64()
                    .unwrap()
                    .total_cmp(&b["position"].as_f64().unwrap())
            });
        }
        Ok(rows)
    }
}
impl TeamRead<'_> {
    fn row(&self, node: &Value, org: &Value) -> io::Result<Option<Value>> {
        let required: &[&str] = match self {
            Self::List => &["name", "key"],
            Self::States(_) => &["name", "type", "color"],
            Self::Labels(_) => &["name", "color"],
            Self::Members(_) => &["displayName"],
        };
        if required.iter().any(|k| !node[k].is_string()) {
            return Err(invalid("Incomplete Linear team row"));
        }
        let row = match self {
            Self::List => {
                let mut row = base(node, org, &["id", "key", "name"])?;
                if let (Some(org_key), Some(team_key)) =
                    (org["urlKey"].as_str(), node["key"].as_str())
                    && [org_key, team_key]
                        .iter()
                        .all(|s| !s.is_empty() && !matches!(s.trim(), "." | ".."))
                {
                    let mut url = reqwest::Url::parse("https://linear.app/").unwrap();
                    url.path_segments_mut()
                        .unwrap()
                        .extend([org_key, "team", team_key, "all"]);
                    row["url"] = url.as_str().into();
                }
                row
            }
            Self::States(_) if node["position"].as_f64().is_some() => {
                fields(node, &["id", "name", "type", "color", "position"])
            }
            Self::Labels(_) if node["isGroup"] == true => return Ok(None),
            Self::Labels(_) if node["isGroup"] == false => fields(node, &["id", "name", "color"]),
            Self::Members(_) => fields(node, &["id", "displayName", "name", "email", "avatarUrl"]),
            _ => return Err(invalid("Missing Linear team resource fields")),
        };
        Ok(Some(row))
    }
}
