use super::super::{
    DENIED, Fault, Grants, INVALID, Store, TOO_LARGE, TeamRead, Value,
    agent::{resolve_team, team_summary},
    bounded, json,
};
use ruca_workspace::linear::shared_views::{IssueList, newest_issues_first};
use std::io;

impl Grants {
    pub fn issue_list(&self, store: &Store, agent: bool, p: &Value) -> Result<Value, Fault> {
        if self.issue_names.is_empty() {
            return Err(DENIED);
        }
        if !(p.is_null() && !agent
            || p.as_object().is_some_and(|m| {
                m.keys().all(|k| {
                    matches!(k.as_str(), "workspaceId" | "limit" | "filter")
                        || if agent {
                            k == "teamInput"
                        } else {
                            k == "attributeFilter"
                        }
                })
            }))
        {
            return Err(INVALID);
        }
        let text = |key: &str| {
            p.get(key)
                .map(|v| {
                    v.as_str()
                        .map(str::trim)
                        .filter(|s| {
                            !s.is_empty() && s.len() <= 255 && !s.chars().any(char::is_control)
                        })
                        .ok_or(INVALID)
                })
                .transpose()
        };
        let filter = text("filter")?.unwrap_or("assigned");
        if !agent && filter == "open" {
            return Err(INVALID);
        }
        let workspace = text("workspaceId")?;
        let input = text("teamInput")?;
        let limit = p
            .get("limit")
            .map(|v| {
                v.as_f64()
                    .map(|n| n.clamp(1., 216.) as usize)
                    .ok_or(INVALID)
            })
            .transpose()?
            .or(if agent { None } else { Some(20) });
        let _slot = self
            .slots
            .try_acquire()
            .map_err(|_| ("busy", "Linear requests are currently busy"))?;
        let approved = self.visible_accounts(
            store,
            &self.issue_names,
            workspace,
            workspace == Some("all") || (workspace.is_none() && input.is_some()),
        )?;
        let team = if let Some(raw) = input {
            let (teams, _) = Self::team_rows(store, &approved, TeamRead::List, false)?;
            Some(resolve_team(&teams, raw)?.clone())
        } else {
            None
        };
        let resolved = team
            .as_ref()
            .and_then(|t| t["workspaceId"].as_str())
            .or(workspace);
        let team_id = team.as_ref().and_then(|t| t["id"].as_str());
        let options =
            IssueList::new(filter, team_id, p.get("attributeFilter")).map_err(|_| INVALID)?;
        if options.scoped && resolved == Some("all") {
            return Err(INVALID);
        }
        let mut rows = Vec::new();
        let mut errors = Vec::new();
        let mut bytes = 0;
        let mut more = false;
        for a in &approved {
            if team.is_some() && resolved != Some(a.workspace.as_str()) {
                continue;
            }
            match a.list_issues(store,&options,limit.unwrap_or(usize::MAX),agent) {
                Ok(mut page)=>{
                    bytes+=page.to_string().len();
                    if bytes>3*1024*1024{return Err(TOO_LARGE);}
                    more|=page["hasMore"]==true;
                    rows.append(page["items"].as_array_mut().ok_or(INVALID)?);
                },
                Err(e) if e.kind()==io::ErrorKind::PermissionDenied=>return Err(DENIED),
                Err(e) if e.kind()==io::ErrorKind::FileTooLarge=>return Err(TOO_LARGE),
                Err(_)=>errors.push(if agent{
                    json!({"workspace":{"id":a.workspace,"name":a.label},"code":"linear_write_failed","message":"Could not read the selected Linear workspace"})
                }else{
                    json!({"workspaceId":a.workspace,"workspaceName":a.label,"type":"unknown","message":"Could not read the selected Linear workspace"})
                }),
            }
        }
        for a in approved {
            a.check(store).map_err(|_| DENIED)?;
        }
        newest_issues_first(&mut rows, "updatedAt");
        if let Some(cap) = limit {
            more |= rows.len() > cap;
            rows.truncate(cap);
        }
        if !agent {
            return bounded(json!({"items":rows,"hasMore":more,"errors":errors}));
        }
        let mut meta = json!({"filter":filter,"limit":limit,"returned":rows.len(),"hasMore":more,"partial":!errors.is_empty(),"workspaceErrors":errors});
        if let Some(w) = resolved {
            meta["workspaceId"] = w.into();
        }
        if let Some(t) = team {
            meta["team"] = team_summary(&t, false);
        }
        bounded(json!({"issues":rows,"truncated":more,"meta":meta}))
    }
}
