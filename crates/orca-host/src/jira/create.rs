mod screen;
use super::{
    BUSY, DENIED, Fault, Grant, INVALID, UNAVAILABLE, connection, numeric_id, project,
    response_status,
};
use anyhow::{Result, ensure};
use orca_workspace::jira::{Create, Jira, rest_url};
use reqwest::{
    Method,
    header::{CONTENT_TYPE, HeaderValue},
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use tokio::time::{Duration, Instant};

pub(super) type Projects = BTreeMap<(String, String), (String, String)>;

pub(super) fn grants(args: &[String]) -> Result<Projects> {
    ensure!(
        args.len() <= 384 && args.len().is_multiple_of(3),
        "Approve at most 128 Jira project and issue type pairs"
    );
    let mut projects = BTreeMap::new();
    for item in args.chunks_exact(3) {
        let viewer = connection::account_id(&item[0]).map_err(anyhow::Error::msg)?;
        let (key, id) = project::parse_grant(&item[1])?;
        ensure!(
            numeric_id(&item[2]),
            "Expected a numeric Jira issue type ID"
        );
        ensure!(
            projects
                .insert((id, item[2].clone()), (key, viewer))
                .is_none(),
            "Duplicate Jira creation approval"
        );
    }
    Ok(projects)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Input {
    site_id: Option<String>,
    project_id: String,
    issue_type_id: String,
    title: String,
    description: Option<String>,
    #[serde(default)]
    custom_fields: Map<String, Value>,
    #[serde(default)]
    user_field_keys: Vec<String>,
}

fn created(reply: &Value, project: &str, site: &str) -> Option<Value> {
    let id = reply["id"].as_str().filter(|s| numeric_id(s))?;
    let key = reply["key"].as_str()?;
    let (prefix, number) = key.split_once('-')?;
    (prefix == project && numeric_id(number))
        .then(|| json!({"ok":true,"id":id,"key":key,"url":format!("{site}/browse/{key}")}))
}

impl Grant {
    async fn create_target(
        &self,
        project: &str,
        project_id: &str,
        viewer: &str,
        deadline: Instant,
    ) -> Result<(), Fault> {
        self.check_write_viewer(viewer, deadline).await?;
        let identity = self
            .directory_page(&format!("project/{project_id}"), &[], true, deadline)
            .await?;
        if identity["key"] != project || identity["id"] != project_id {
            return Err(DENIED);
        }
        Ok(())
    }

    pub(crate) fn can_create(&self) -> bool {
        !self.creations.is_empty()
    }

    pub(crate) async fn create_issue(&self, params: Value) -> Result<Value, Fault> {
        if !self.can_create() {
            return Err(DENIED);
        }
        if params.to_string().len() > 128 * 1024 {
            return Err(INVALID);
        }
        let mut p: Input = serde_json::from_value(params).map_err(|_| INVALID)?;
        if p.site_id
            .as_deref()
            .is_some_and(|s| s != self.site && Some(s) != self.cloud.as_deref())
        {
            return Err(DENIED);
        }
        let project_id = p.project_id.clone();
        let (project, viewer) = self
            .creations
            .get(&(p.project_id.clone(), p.issue_type_id.clone()))
            .ok_or(DENIED)?;
        if p.title.chars().any(char::is_control)
            || p.description.as_deref().is_some_and(|v| v.contains('\0'))
            || p.custom_fields.len() > 64
            || p.user_field_keys.len() > 64
        {
            return Err(INVALID);
        }
        let standards = screen::standard_keys(&p.custom_fields)?;
        let _slot = self.capacity.try_acquire().map_err(|_| BUSY)?;
        let deadline = Instant::now() + Duration::from_secs(80);
        let mut text_fields = Vec::new();
        if !standards.is_empty() {
            self.create_target(project, &project_id, viewer, deadline)
                .await?;
            let route =
                orca_workspace::jira::create_metadata_path(&project_id, Some(&p.issue_type_id))
                    .map_err(|_| INVALID)?;
            let fields = self
                .metadata(&route, true, true, deadline, screen::field)
                .await?;
            text_fields = screen::validate(
                &fields,
                &standards,
                &p.custom_fields,
                &mut p.user_field_keys,
                self.is_server(),
            )?;
        }
        let captured = self.site_request.try_clone().ok_or(UNAVAILABLE)?;
        let site = self.site.clone();
        let fields = tokio::task::spawn_blocking(move || {
            let api = Jira::from_env(Some(&site)).map_err(|_| DENIED)?;
            api.check_paired_credential(&captured).map_err(|_| DENIED)?;
            for (name, text) in text_fields {
                p.custom_fields
                    .insert(name, api.text_body(&text).map_err(|_| INVALID)?);
            }
            api.create_fields(Create {
                project: &p.project_id,
                kind: &p.issue_type_id,
                title: &p.title,
                body: p.description.as_deref().unwrap_or(""),
                fields: Value::Object(p.custom_fields),
                user_fields: &p.user_field_keys,
            })
            .map_err(|_| INVALID)
        })
        .await
        .map_err(|_| UNAVAILABLE)??;
        self.create_target(project, &project_id, viewer, deadline)
            .await?;
        let mut request = self.site_request.try_clone().ok_or(UNAVAILABLE)?;
        *request.url_mut() = rest_url(request.url().as_str(), "issue").map_err(|_| UNAVAILABLE)?;
        *request.method_mut() = Method::POST;
        request
            .headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        *request.body_mut() = Some(
            serde_json::to_vec(&json!({"fields":fields}))
                .map_err(|_| INVALID)?
                .into(),
        );
        self.current_write_payload(None).await?;
        if Instant::now() >= deadline {
            return Err(UNAVAILABLE);
        }
        let response = response_status(&self.client, request, 201).await;
        if let Ok(Ok(reply)) = response
            && let Some(result) = created(&reply, project, &self.site)
        {
            return Ok(result);
        }
        // Jira accepts no caller-assigned issue ID. A lost reply must not replay the creation.
        Ok(
            json!({"ok":false,"error":"Could not confirm creation. Check the selected Jira project before retrying."}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creation_uses_only_the_approved_project_and_browse_origin() {
        let site = "https://jira.test/tracker";
        let approved = ["alice", "ENG=20", "4"].map(String::from);
        assert_eq!(grants(&approved).unwrap().len(), 1);
        assert!(grants(&[approved.clone(), approved].concat()).is_err());
        let reply = json!({"id":"9","key":"ENG-7","self":"https://wrong.invalid/9"});
        assert_eq!(
            created(&reply, "ENG", site).unwrap()["url"],
            "https://jira.test/tracker/browse/ENG-7"
        );
        assert!(created(&reply, "OTHER", site).is_none());
        assert!(created(&json!({"id":"x","key":"ENG-7"}), "ENG", site).is_none());
        assert!(created(&json!({"id":"9","key":"ENG-7/1"}), "ENG", site).is_none());
    }
}
