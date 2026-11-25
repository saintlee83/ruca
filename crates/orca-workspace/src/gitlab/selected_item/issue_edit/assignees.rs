//! GitLab's /assign and /unassign apply deltas to a numeric issue. Only assembled,
//! literal usernames from the selected project's provider records reach this endpoint.
use super::{GitLab, IssueUpdate, Method, Value, invalid, io, json};
use crate::gitlab::{Page, field_updates::usernames};
use std::collections::{BTreeMap, BTreeSet};

type Users = BTreeMap<String, u64>;
fn member(v: &Value) -> io::Result<(String, u64)> {
    let name = v["username"]
        .as_str()
        .ok_or_else(|| invalid("Missing GitLab username"))?;
    let id = v["id"]
        .as_u64()
        .filter(|v| *v > 0 && *v <= 9_007_199_254_740_991)
        .ok_or_else(|| invalid("Missing GitLab user ID"))?;
    if name.is_empty()
        || name.len() > 255
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'))
    {
        return Err(invalid("Invalid GitLab username"));
    }
    Ok((name.to_ascii_lowercase(), id))
}
fn current(issue: &Value) -> io::Result<Users> {
    let list = issue["assignees"]
        .as_array()
        .filter(|r| r.len() <= 100)
        .ok_or_else(|| invalid("Cannot verify the GitLab issue assignees"))?;
    let mut out = Users::new();
    for row in list {
        let (name, id) = member(row)?;
        if out.insert(name, id).is_some() {
            return Err(invalid("Duplicate GitLab issue assignee"));
        }
    }
    Ok(out)
}
fn active_member(api: &GitLab, name: &str, guard: &impl Fn() -> io::Result<()>) -> io::Result<u64> {
    let mut url = api.url(&["members", "all"]);
    url.query_pairs_mut().append_pair("query", name);
    for page in 1..=10 {
        guard()?;
        let result = api.page(url.clone(), Page { page, limit: 100 })?;
        let rows = result["items"]
            .as_array()
            .filter(|v| v.len() <= 100)
            .ok_or_else(|| invalid("Invalid GitLab project members page"))?;
        let mut exact = rows.iter().filter(|v| {
            v["username"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(name))
        });
        if let Some(user) = exact.next() {
            if exact.next().is_some() || user["state"] != "active" {
                break;
            }
            return member(user).map(|(_, id)| id);
        }
        if result["nextPage"].as_u64() != Some(u64::from(page) + 1) {
            break;
        }
    }
    Err(invalid(
        "Cannot verify an active member of the selected GitLab project",
    ))
}
// In single-assignee mode GitLab implements /assign as replacement and /unassign as clear.
// Bind the capability to this work item's global ID, project URL and original IID.
fn require_deltas(api: &GitLab, issue: &Value) -> io::Result<()> {
    const CAPABILITY: &str = "query RucaIssueAssignmentMode($id: WorkItemID!) { workItem(id:$id) { id iid webUrl workItemType { widgetDefinitions { __typename ... on WorkItemWidgetDefinitionAssignees { allowsMultipleAssignees } } } } }";
    let id = format!(
        "gid://gitlab/WorkItem/{}",
        issue["id"]
            .as_u64()
            .ok_or_else(|| invalid("Missing GitLab issue ID"))?
    );
    let iid = issue["iid"]
        .as_u64()
        .ok_or_else(|| invalid("Missing GitLab issue IID"))?;
    let reply = api.field_graphql(CAPABILITY, json!({"id":id}))?;
    let item = &reply["data"]["workItem"];
    let root = format!(
        "{}/{}/-/",
        api.instance.as_str().trim_end_matches('/'),
        api.project
    );
    let verified_url = item["webUrl"].as_str().is_some_and(|v| {
        ["work_items", "issues"].iter().any(|kind| {
            v.trim_end_matches('/')
                .eq_ignore_ascii_case(&format!("{root}{kind}/{iid}"))
        })
    });
    let widgets = item["workItemType"]["widgetDefinitions"]
        .as_array()
        .ok_or_else(|| {
            invalid("Cannot verify multiple-assignee support on the selected GitLab issue")
        })?;
    let mut found = widgets
        .iter()
        .filter(|w| w["__typename"] == "WorkItemWidgetDefinitionAssignees");
    if reply
        .get("errors")
        .is_some_and(|v| v.as_array().is_none_or(|rows| !rows.is_empty()))
        || item["id"] != id
        || item["iid"]
            .as_u64()
            .or_else(|| item["iid"].as_str()?.parse::<u64>().ok())
            != Some(iid)
        || !verified_url
        || !found
            .next()
            .is_some_and(|w| w["allowsMultipleAssignees"] == true)
        || found.next().is_some()
    {
        return Err(invalid(
            "This issue does not confirm support for individual assignee changes",
        ));
    }
    Ok(())
}
pub(super) struct Assignments {
    add: Users,
    remove: Users,
    absent: BTreeSet<String>,
}
impl Assignments {
    pub fn validate(fields: &IssueUpdate) -> io::Result<()> {
        if !usernames(&fields.add_assignees)?.is_disjoint(&usernames(&fields.remove_assignees)?) {
            return Err(invalid("Cannot add and remove the same GitLab assignee"));
        }
        Ok(())
    }
    pub fn prepare(
        api: &GitLab,
        issue: &Value,
        fields: &IssueUpdate,
        guard: &impl Fn() -> io::Result<()>,
    ) -> io::Result<Self> {
        let mut add = Users::new();
        let mut remove = Users::new();
        let absent = usernames(&fields.remove_assignees)?;
        if fields.add_assignees.is_empty() && fields.remove_assignees.is_empty() {
            return Ok(Self {
                add,
                remove,
                absent,
            });
        }
        let actual = current(issue)?;
        for name in &absent {
            if let Some(id) = actual.get(name) {
                remove.insert(name.clone(), *id);
            }
        }
        for name in usernames(&fields.add_assignees)? {
            if let Some(id) = actual.get(&name) {
                add.insert(name, *id);
                continue;
            }
            let id = active_member(api, &name, guard)?;
            add.insert(name, id);
        }
        Ok(Self {
            add,
            remove,
            absent,
        })
    }
    fn is_empty(&self) -> bool {
        self.add.is_empty() && self.absent.is_empty()
    }
    pub fn check_mode(&self, api: &GitLab, issue: &Value) -> io::Result<()> {
        if !self.satisfied(issue)? {
            require_deltas(api, issue)?;
        }
        Ok(())
    }
    pub fn satisfied(&self, issue: &Value) -> io::Result<bool> {
        if self.is_empty() {
            return Ok(true);
        }
        let actual = current(issue)?;
        Ok(self
            .add
            .iter()
            .all(|(user, id)| actual.get(user) == Some(id))
            && self.absent.iter().all(|n| !actual.contains_key(n)))
    }
    pub fn same_users(&self, a: &Value, b: &Value) -> io::Result<bool> {
        Ok(self.is_empty() || current(a)? == current(b)?)
    }
    pub fn apply(
        &self,
        api: &GitLab,
        iid: &str,
        mut row: Value,
        read: impl Fn() -> io::Result<Value>,
        guard: impl Fn() -> io::Result<()>,
    ) -> io::Result<Value> {
        if self.is_empty() {
            return Ok(row);
        }
        for (add, targets) in [(false, &self.remove), (true, &self.add)] {
            if targets.is_empty() {
                continue;
            }
            let mut expected = current(&row)?;
            // Reject a reassigned username before composing the command against it.
            let mut change = Vec::new();
            for (name, id) in targets {
                match expected.get(name) {
                    Some(now) if now != id => {
                        return Err(invalid("The selected GitLab assignee identity changed"));
                    }
                    Some(_) if !add => {
                        expected.remove(name);
                        change.push(format!("@{name}"));
                    }
                    None if add => {
                        expected.insert(name.clone(), *id);
                        change.push(format!("@{name}"));
                    }
                    _ => {}
                }
            }
            if change.is_empty() {
                continue;
            }
            guard()?;
            require_deltas(api, &row)?;
            guard()?;
            let verb = if add { "assign" } else { "unassign" };
            let text = format!("/{verb} {}", change.join(" "));
            match api.request(
                Method::POST,
                api.url(&["issues", iid, "notes"]),
                Some(json!({"body":text})),
            ) {
                Ok(r) if r.status() == reqwest::StatusCode::ACCEPTED => {}
                Err(e) if e.get_ref().is_some_and(|v| v.is::<reqwest::Error>()) => {}
                _ => {
                    return Err(invalid(
                        "GitLab did not confirm an assignment command. Refresh the issue before retrying",
                    ));
                }
            }
            let after = read()?;
            let actual = current(&after)?;
            if expected
                .iter()
                .any(|(name, id)| actual.get(name) != Some(id))
                || (!add && targets.keys().any(|n| actual.contains_key(n)))
            {
                return Err(invalid(
                    "GitLab did not confirm the issue's assignment changes",
                ));
            }
            row = after;
        }
        if !self.satisfied(&row)? {
            return Err(invalid("GitLab did not confirm every requested assignment"));
        }
        Ok(row)
    }
}
