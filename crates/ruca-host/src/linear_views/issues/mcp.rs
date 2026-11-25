use super::super::{DENIED, Fault, Grants, INVALID, Store, TOO_LARGE, Value, bounded, json};
use ruca_workspace::linear::shared_views::{McpList, newest_issues_first};
use std::io;

impl Grants {
    pub fn mcp_issues(&self, store: &Store, params: &Value) -> Result<Value, Fault> {
        if self.issue_names.is_empty() {
            return Err(DENIED);
        }
        let request = McpList::parse(params).map_err(|_| INVALID)?;
        let ws = request.workspace.as_deref();
        let all = ws == Some("all");
        let accounts = self.visible_accounts(store, &self.issue_names, ws, all)?;
        if accounts.is_empty() {
            return Err((
                "linear_not_connected",
                "No shared Linear account is available",
            ));
        }
        let _slot = self
            .slots
            .try_acquire()
            .map_err(|_| ("busy", "Linear requests are currently busy"))?;
        let mut rows = Vec::new();
        let mut errors = Vec::new();
        let mut more = false;
        let mut next = None;
        let mut bytes = 0;
        for account in &accounts {
            let limit = request.limit.unwrap_or(usize::MAX);
            match account.list_issues(store, &request.query, limit, false) {
                Ok(mut page) => {
                    more |= page["hasMore"] == true;
                    if !all && let Some(cursor) = page["next"].as_str() {
                        next = Some(
                            McpList::encode_cursor(&account.workspace, cursor)
                                .map_err(|_| INVALID)?,
                        );
                    }
                    bytes += page.to_string().len();
                    if bytes > 3 * 1024 * 1024 {
                        return Err(TOO_LARGE);
                    }
                    rows.append(page["items"].as_array_mut().ok_or(INVALID)?);
                }
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return Err(DENIED),
                Err(e) if e.kind() == io::ErrorKind::FileTooLarge => return Err(TOO_LARGE),
                Err(_) if all => errors.push(json!({
                    "workspace": {"id": account.workspace, "name": account.label},
                    "code": "linear_write_failed",
                    "message": "Could not read the selected Linear workspace"
                })),
                Err(_) => {
                    return Err((
                        "linear_unavailable",
                        "Could not read the selected Linear issues",
                    ));
                }
            }
        }
        for account in &accounts {
            account.check(store).map_err(|_| DENIED)?;
        }
        if errors.len() == accounts.len() {
            return Err((
                "linear_unavailable",
                "Could not read the selected Linear issues",
            ));
        }
        let order = request.order();
        newest_issues_first(&mut rows, order);
        if let Some(cap) = request.limit {
            more |= rows.len() > cap;
            rows.truncate(cap);
        }
        let mut meta = json!({"limit":request.limit,"returned":rows.len(),"hasMore":more,"orderBy":order,
            "workspaceId":if all{"all"}else{&accounts[0].workspace},"partial":!errors.is_empty(),"workspaceErrors":errors});
        if more && let Some(cursor) = next {
            meta["nextCursor"] = cursor.into();
        }
        bounded(json!({"issues":rows,"meta":meta,"truncated":more}))
    }
}
