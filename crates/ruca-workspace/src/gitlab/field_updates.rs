//! GitLab-native field deltas that preserve unrelated concurrent assignments.
use super::*;
use std::collections::BTreeSet;

pub(super) fn usernames(raw: &[String]) -> io::Result<BTreeSet<String>> {
    if raw.len() > 100 {
        return Err(invalid("Use at most 100 GitLab usernames per change"));
    }
    raw.iter()
        .map(|raw| {
            let user = raw.strip_prefix('@').unwrap_or(raw);
            if user.is_empty()
                || user.len() > 255
                || !user
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
            {
                return Err(invalid("Use a GitLab username or @username"));
            }
            Ok(user.to_ascii_lowercase())
        })
        .collect()
}

impl GitLab {
    pub(super) fn change_usernames(
        &self,
        iid: u64,
        mode: &str,
        users: &BTreeSet<String>,
    ) -> io::Result<()> {
        const CHANGE: &str = "mutation EditIssueAssignees($input: IssueSetAssigneesInput!) {
            update: issueSetAssignees(input: $input) { errors item: issue { iid webUrl } }
        }";
        self.field_mutation(Resource::Issue,iid,CHANGE,json!({"projectPath":self.project,"iid":iid.to_string(),"operationMode":mode,"assigneeUsernames":users}))
    }
    pub(super) fn mark_ready(&self, iid: u64) -> io::Result<()> {
        const READY: &str = "mutation MarkMergeRequestReady($input: MergeRequestSetDraftInput!) {
            update: mergeRequestSetDraft(input: $input) { errors item: mergeRequest { iid webUrl } }
        }";
        self.field_mutation(
            Resource::MergeRequest,
            iid,
            READY,
            json!({"projectPath":self.project,"iid":iid.to_string(),"draft":false}),
        )
    }
    pub(super) fn field_graphql_request(
        &self,
        query: &str,
        variables: Value,
    ) -> io::Result<Response> {
        let token = self.token.as_ref().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Configure the selected GitLab token",
            )
        })?;
        let url = self.base.join("/api/graphql").map_err(io::Error::other)?;
        let response = self
            .client
            .post(url)
            .bearer_auth(
                token
                    .to_str()
                    .map_err(|_| invalid("Invalid GitLab token header"))?,
            )
            .header(ACCEPT, "application/json")
            .header(CONTENT_TYPE, "application/json")
            .body(serde_json::to_vec(
                &json!({"query":query,"variables":variables}),
            )?)
            .send()
            .map_err(io::Error::other)?;
        Ok(response)
    }
    pub(super) fn field_graphql(&self, query: &str, variables: Value) -> io::Result<Value> {
        let response = self.field_graphql_request(query, variables)?;
        if !response.status().is_success() {
            return Err(io::Error::other(format!(
                "GitLab GraphQL returned HTTP {}",
                response.status().as_u16()
            )));
        }
        api::read_json(response)
    }
    fn field_mutation(&self, r: Resource, iid: u64, query: &str, input: Value) -> io::Result<()> {
        let reply = self.field_graphql(query, json!({"input":input}))?;
        let update = &reply["data"]["update"];
        let item = &update["item"];
        if reply
            .get("errors")
            .is_some_and(|errors| errors.as_array().is_none_or(|v| !v.is_empty()))
            || update["errors"].as_array().is_none_or(|v| !v.is_empty())
            || item["iid"].as_str().and_then(|s| s.parse().ok()) != Some(iid)
            || item["webUrl"]
                .as_str()
                .filter(|url| url.starts_with("https://"))
                .and_then(|url| self.iid(r, url).ok())
                != Some(iid)
        {
            return Err(io::Error::other(
                "GitLab GraphQL did not confirm this project and IID",
            ));
        }
        Ok(())
    }
}
