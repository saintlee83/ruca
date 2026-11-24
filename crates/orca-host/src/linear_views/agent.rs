use super::{DENIED, Fault, Grants, INVALID, Store, TeamRead, Value, bounded, json};

pub(super) fn team_summary(team: &Value, include_url: bool) -> Value {
    let mut summary = json!({"id":team["id"],"name":team["name"],"key":team["key"],
        "workspace":{"id":team["workspaceId"],"name":team["workspaceName"]}});
    if include_url && let Some(url) = team["url"].as_str() {
        summary["url"] = url.into();
    }
    summary
}

pub(super) fn resolve_team<'a>(teams: &'a [Value], input: &str) -> Result<&'a Value, Fault> {
    for field in ["id", "key"] {
        let mut matches = teams.iter().filter(|t| {
            t[field]
                .as_str()
                .is_some_and(|v| v.eq_ignore_ascii_case(input))
        });
        if let Some(team) = matches.next() {
            if matches.next().is_some() {
                return Err((
                    "linear_workspace_ambiguous",
                    "Choose a workspace for the ambiguous Linear team",
                ));
            }
            return Ok(team);
        }
    }
    Err((
        "linear_team_required",
        "No shared Linear team matched the supplied ID or key",
    ))
}

impl Grants {
    pub fn agent_teams(&self, store: &Store, method: &str, params: &Value) -> Result<Value, Fault> {
        if self.team_names.is_empty() {
            return Err(DENIED);
        }
        let list = method == "linear.agentTeamList";
        let p = params.as_object().ok_or(INVALID)?;
        if p.keys()
            .any(|k| k != "workspaceId" && (list || k != "teamInput"))
        {
            return Err(INVALID);
        }
        let workspace = p
            .get("workspaceId")
            .map(|v| {
                v.as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && s.len() <= 128 && (list || *s != "all"))
                    .ok_or(INVALID)
            })
            .transpose()?;
        let input = if list {
            None
        } else {
            Some(
                params["teamInput"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && s.len() <= 255 && !s.chars().any(char::is_control))
                    .ok_or(INVALID)?,
            )
        };
        let _slot = self
            .slots
            .try_acquire()
            .map_err(|_| ("busy", "Linear requests are currently busy"))?;
        let approved = self.visible_accounts(
            store,
            &self.team_names,
            workspace,
            workspace == Some("all") || (!list && workspace.is_none()),
        )?;
        let (teams, errors) = Self::team_rows(store, &approved, TeamRead::List, list)?;
        let Some(input) = input else {
            let mut meta = json!({"returned":teams.len(),"partial":!errors.is_empty(),"workspaceErrors":errors});
            if let Some(w) = workspace {
                meta["workspaceId"] = w.into();
            }
            let rows: Vec<_> = teams.iter().map(|team| team_summary(team, true)).collect();
            return bounded(json!({"teams":rows,"meta":meta}));
        };
        let team = resolve_team(&teams, input)?;
        let workspace = team["workspaceId"].as_str().ok_or(INVALID)?;
        let id = team["id"].as_str().ok_or(INVALID)?;
        let account = self.account(store, &self.team_names, Some(workspace))?;
        let (field, read) = match method {
            "linear.agentTeamLabels" => ("labels", TeamRead::Labels(id)),
            "linear.agentTeamMembers" => ("members", TeamRead::Members(id)),
            "linear.agentTeamStates" => ("states", TeamRead::States(id)),
            _ => return Err(INVALID),
        };
        let (mut rows, _) = Self::team_rows(store, &[account], read, false)?;
        if field == "members" {
            for row in &mut rows {
                if let Some(fields) = row.as_object_mut() {
                    fields.retain(|k, _| matches!(k.as_str(), "id" | "displayName" | "avatarUrl"));
                }
            }
        }
        for a in approved {
            a.check(store).map_err(|_| DENIED)?;
        }
        bounded(
            json!({"team":team_summary(team,false),"meta":{"workspaceId":workspace,"returned":rows.len()},field:rows}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resolves_ids_before_keys_and_reports_ambiguity_in_the_visible_directory() {
        let teams = [
            json!({"id":"first","key":"X","workspaceId":"A","workspaceName":"Alpha","url":"base"}),
            json!({"id":"X","key":"x"}),
        ];
        assert_eq!(resolve_team(&teams, "x").unwrap()["id"], "X");
        let other = [json!({"id":"Y","key":"x"}), teams[0].clone()];
        assert_eq!(
            resolve_team(&other, "X").unwrap_err().0,
            "linear_workspace_ambiguous"
        );
        assert_eq!(
            resolve_team(&other, "private").unwrap_err().0,
            "linear_team_required"
        );
        let summary = team_summary(&teams[0], false);
        assert_eq!(summary["workspace"], json!({"id":"A","name":"Alpha"}));
        assert!(summary.get("url").is_none() && summary.get("workspaceId").is_none());
    }
}
