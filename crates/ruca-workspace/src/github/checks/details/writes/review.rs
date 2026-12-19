//! Only host-generated GraphQL documents and provider-issued numeric check
//! IDs reach the write client. Keep the reviewed pull and registration pinned.
use super::*;
use crate::github::{checks::rerun, manage};
const ACCEPT: &str = "application/vnd.github+json";
impl Api<'_> {
    pub(super) fn change_review(
        &self,
        target: &WriteTarget,
        number: u64,
        pull: &Value,
        change: Write<'_>,
        mut guard: impl FnMut() -> io::Result<bool>,
    ) -> io::Result<WriteReceipt> {
        let object = target.item.ok_or_else(changed)?;
        let mut authorized = || -> io::Result<()> {
            let latest = self.json(&format!("/pulls/{number}"))?;
            if self.verify_item(&latest, target.kind)? != object
                || id(&latest["base"]["repo"]["id"]) != Some(target.repository)
                || latest["head"]["sha"] != pull["head"]["sha"]
                || latest["node_id"] != pull["node_id"]
                || latest["merged"] == true
                || latest["state"] != "open"
            {
                return Err(changed());
            }
            self.remaining()?;
            if !guard()? {
                return Err(changed());
            }
            Ok(())
        };
        match change {
            Write::Reviewers {
                users, teams, add, ..
            } => {
                if users.len() + teams.len() > 100 {
                    return Err(invalid("Select up to 100 reviewers"));
                }
                manage::validate_reviewers(users, teams)?;
                let path = format!("/pulls/{number}/requested_reviewers");
                let method = if add { Method::POST } else { Method::DELETE };
                authorized()?;
                let response = api_request(
                    &self.client,
                    method,
                    &format!("{}{path}", self.base),
                    ACCEPT,
                    self.token,
                )
                .timeout(self.remaining()?)
                .json(&json!({"reviewers":users,"team_reviewers":teams}))
                .send()
                .map_err(|_| changed())?;
                if !response.status().is_success() {
                    return Err(changed());
                }
                let state = self.json(&path)?;
                manage::confirm_reviewers(&state, users, teams, add)?;
            }
            Write::Manage { change, .. } => {
                let endpoint = manage::graph_url(self.base)?;
                manage::change_selected(pull, change, |query, vars| {
                    if query.trim_start().starts_with("mutation") {
                        authorized()?;
                    }
                    let response =
                        api_request(&self.client, Method::POST, &endpoint, ACCEPT, self.token)
                            .timeout(self.remaining()?)
                            .json(&json!({"query":query,"variables":vars}))
                            .send()
                            .map_err(|_| changed())?;
                    manage::graph_data(json_response(response)?)
                })?;
            }
            Write::Rerun { head, failed_only } => {
                // A batch can partially succeed. Verify each run's source
                // again and never retry a partially accepted batch.
                rerun::rerun_checked(self.base, number, head, failed_only, self.token, |path| {
                    authorized()?;
                    let response = api_request(
                        &self.client,
                        Method::POST,
                        &format!("{}{path}", self.base),
                        ACCEPT,
                        self.token,
                    )
                    .timeout(self.remaining()?)
                    .send()
                    .map_err(|_| changed())?;
                    if response.status() != reqwest::StatusCode::CREATED {
                        return Err(changed());
                    }
                    Ok(())
                })?;
            }
            _ => return Err(changed()),
        }
        Ok(WriteReceipt { object, number })
    }
}
