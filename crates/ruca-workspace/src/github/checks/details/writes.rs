//! Exact GitHub write targets. Verify the repository, account and selected item
//! on the service before posting. Never follow a URL supplied in a reply.
use super::{
    Api, MAX_ID, Method, RuntimeBinding, Value, id, invalid, io, json, require_head, text,
};
use super::{api_request, json_response};
use crate::github::{self, ReviewAction};
mod review;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TargetKind {
    Create,
    Attachment,
    Issue(u64),
    Pull(u64),
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WriteTarget {
    pub repository: u64,
    pub actor: u64,
    pub item: Option<u64>,
    pub kind: TargetKind,
}
pub enum Write<'a> {
    Create {
        title: &'a str,
        body: &'a str,
    },
    Edit {
        updated: &'a str,
        title: Option<&'a str>,
        body: Option<&'a str>,
        open: Option<bool>,
    },
    Comment {
        body: &'a str,
    },
    ChangeComment {
        id: u64,
        updated: &'a str,
        body: Option<&'a str>,
    },
    Review {
        head: &'a str,
        path: &'a str,
        line: u32,
        left: bool,
        body: &'a str,
    },
    Reply {
        head: &'a str,
        parent: u64,
        body: &'a str,
    },
    Manage {
        head: &'a str,
        change: github::manage::Change<'a>,
    },
    Reviewers {
        head: &'a str,
        users: &'a [String],
        teams: &'a [String],
        add: bool,
    },
    Rerun {
        head: &'a str,
        failed_only: bool,
    },
    Merge {
        head: &'a str,
    },
}
#[derive(Debug, PartialEq, Eq)]
pub struct WriteReceipt {
    pub object: u64,
    pub number: u64,
}
fn changed() -> io::Error {
    invalid("GitHub did not confirm the selected repository, author or work item")
}
fn title(value: &str) -> io::Result<()> {
    if value.trim().is_empty() || value.len() > 1024 || value.chars().any(char::is_control) {
        return Err(invalid("Invalid item title"));
    }
    Ok(())
}

impl RuntimeBinding {
    pub fn write_target(&self, kind: TargetKind) -> io::Result<WriteTarget> {
        self.with_api(None, |api| {
            api.identify_write(kind).map(|(target, _)| target)
        })
    }
    /// Upload bytes only to the fixed public service. Browser-facing
    /// filenames and repository IDs are never taken from client input.
    pub fn upload_image(
        &self,
        target: &WriteTarget,
        request: uuid::Uuid,
        bytes: Vec<u8>,
        guard: impl FnOnce() -> bool,
    ) -> io::Result<String> {
        if target.kind != TargetKind::Attachment
            || self.project_host() != "github.com"
            || !self.has_project_account()
            || request.is_nil()
            || bytes.len() > 2 * 1024 * 1024
        {
            return Err(changed());
        }
        self.with_api(None, |api| {
            api.upload(
                target,
                request,
                bytes,
                "https://uploads.github.com/user-attachments/assets",
                || self.verify_project_account(api.token, guard()),
            )
        })
    }
    pub fn write_item(
        &self,
        store: &crate::Store,
        target: &WriteTarget,
        operation: Write<'_>,
        mut guard: impl FnMut() -> bool,
    ) -> io::Result<WriteReceipt> {
        if !self.has_project_account() {
            return Err(changed());
        }
        self.with_api(None, |api| {
            let mut submitted = false;
            let result = api.write_item(target, operation, || {
                if super::instance::token(self.account.as_ref().map(|(_, key)| key))?.as_deref()
                    != api.token
                {
                    return Err(changed());
                }
                store.invalidate_github_checks()?;
                let allowed = guard();
                submitted |= allowed;
                Ok(allowed)
            });
            if submitted {
                store.invalidate_github_checks()?;
            }
            result
        })
    }
}
impl Api<'_> {
    fn upload(
        &self,
        target: &WriteTarget,
        request: uuid::Uuid,
        bytes: Vec<u8>,
        endpoint: &str,
        check: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<String> {
        let (suffix, mime) = match crate::file_metadata::inline_image_mime(&bytes) {
            Some("image/png") => ("png", "image/png"),
            Some("image/jpeg") => ("jpg", "image/jpeg"),
            _ => return Err(invalid("Choose a PNG or JPEG image")),
        };
        if self.identify_write(TargetKind::Attachment)?.0 != *target {
            return Err(changed());
        }
        let token = self.require_account()?;
        check()?;
        let result = github::attachments::send_selected(
            target.repository,
            endpoint,
            token,
            &format!("image-{request}.{suffix}"),
            mime,
            bytes,
        )?;
        let value = text(&result["url"])
            .and_then(|v| v.strip_prefix("https://github.com/user-attachments/assets/"))
            .filter(|v| {
                !v.contains(token)
                    && (1..=128).contains(&v.len())
                    && v.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            })
            .ok_or_else(changed)?;
        Ok(value.to_owned())
    }

    fn identify_write(&self, kind: TargetKind) -> io::Result<(WriteTarget, Value)> {
        self.require_account()?;
        let (origin, slug) = self.base.rsplit_once("/repos/").ok_or_else(changed)?;
        let user = json_response(
            api_request(
                &self.client,
                Method::GET,
                &format!("{origin}/user"),
                "application/vnd.github+json",
                self.token,
            )
            .timeout(self.remaining()?)
            .send()
            .map_err(|_| changed())?,
        )?;
        let repo = self.json("")?;
        if text(&user["login"]).is_none()
            || text(&repo["full_name"]).is_none_or(|name| !name.eq_ignore_ascii_case(slug))
            || repo["archived"] == true
            || repo["disabled"] == true
        {
            return Err(changed());
        }
        let mut target = WriteTarget {
            repository: id(&repo["id"]).ok_or_else(changed)?,
            actor: id(&user["id"]).ok_or_else(changed)?,
            item: None,
            kind,
        };
        let selected = match kind {
            TargetKind::Attachment => Value::Null,
            TargetKind::Create => {
                if repo["has_issues"] != true {
                    return Err(changed());
                }
                Value::Null
            }
            TargetKind::Issue(n) | TargetKind::Pull(n) => {
                if !(1..=MAX_ID).contains(&n) {
                    return Err(changed());
                }
                let path = if matches!(kind, TargetKind::Issue(_)) {
                    "issues"
                } else {
                    "pulls"
                };
                let item = self.json(&format!("/{path}/{n}"))?;
                let item_id = self.verify_item(&item, kind)?;
                if let TargetKind::Pull(_) = kind
                    && id(&item["base"]["repo"]["id"]) != Some(target.repository)
                {
                    return Err(changed());
                }
                target.item = Some(item_id);
                item
            }
        };
        Ok((target, selected))
    }
    fn verify_item(&self, item: &Value, kind: TargetKind) -> io::Result<u64> {
        let actual = id(&item["number"]).ok_or_else(changed)?;
        match kind {
            TargetKind::Attachment => return Err(changed()),
            TargetKind::Create | TargetKind::Issue(_) => {
                if matches!(kind,TargetKind::Issue(n) if actual!=n)
                    || item.get("pull_request").is_some()
                    || text(&item["repository_url"])
                        .is_none_or(|u| !u.eq_ignore_ascii_case(self.base))
                {
                    return Err(changed());
                }
            }
            TargetKind::Pull(n) => {
                let slug = self.slug()?;
                if n != actual
                    || text(&item["base"]["repo"]["full_name"])
                        .is_none_or(|name| !name.eq_ignore_ascii_case(slug))
                {
                    return Err(changed());
                }
            }
        }
        id(&item["id"]).ok_or_else(changed)
    }

    fn write_item(
        &self,
        target: &WriteTarget,
        change: Write<'_>,
        mut guard: impl FnMut() -> io::Result<bool>,
    ) -> io::Result<WriteReceipt> {
        let (now, item) = self.identify_write(target.kind)?;
        if &now != target {
            return Err(changed());
        }
        let number = match target.kind {
            TargetKind::Attachment => return Err(changed()),
            TargetKind::Create => 0,
            TargetKind::Issue(n) | TargetKind::Pull(n) => n,
        };
        let check_head = |head: &str| -> io::Result<()> {
            require_head(head)?;
            if item["head"]["sha"] != head || item["state"] != "open" || item["merged"] == true {
                return Err(changed());
            }
            Ok(())
        };
        if let Write::Manage { head, .. }
        | Write::Reviewers { head, .. }
        | Write::Rerun { head, .. } = &change
        {
            if !matches!(target.kind, TargetKind::Pull(_)) {
                return Err(changed());
            }
            check_head(head)?;
            return self.change_review(target, number, &item, change, guard);
        }
        let verify_comment = |comment: &Value, expected: u64| {
            id(&comment["id"]) == Some(expected)
                && id(&comment["user"]["id"]) == Some(target.actor)
                && text(&comment["issue_url"]).is_some_and(|url| {
                    url.eq_ignore_ascii_case(&format!("{}/issues/{number}", self.base))
                })
        };
        let (method, path, payload) = match (&change, target.kind) {
            (
                Write::ChangeComment {
                    id: comment_id,
                    updated,
                    body,
                },
                TargetKind::Issue(_),
            ) => {
                if !(1..=MAX_ID).contains(comment_id) {
                    return Err(changed());
                }
                let path = format!("/issues/comments/{comment_id}");
                let comment = self.json(&path)?;
                if !verify_comment(&comment, *comment_id)
                    || text(&comment["updated_at"]) != Some(*updated)
                {
                    return Err(changed());
                }
                if let Some(body) = body {
                    github::check_body(body, false)?;
                    (Method::PATCH, path, json!({"body":body}))
                } else {
                    (Method::DELETE, path, Value::Null)
                }
            }
            (Write::Create { title: name, body }, TargetKind::Create) => {
                title(name)?;
                github::check_body(body, true)?;
                (
                    Method::POST,
                    "/issues".into(),
                    json!({"title":name,"body":body}),
                )
            }
            (
                Write::Edit {
                    updated,
                    title: name,
                    body,
                    open,
                },
                TargetKind::Issue(_) | TargetKind::Pull(_),
            ) => {
                if text(&item["updated_at"]) != Some(*updated) || item["merged"] == true {
                    return Err(changed());
                }
                let mut fields = json!({});
                if let Some(name) = name {
                    title(name)?;
                    fields["title"] = json!(name);
                }
                if let Some(body) = body {
                    github::check_body(body, true)?;
                    fields["body"] = json!(body);
                }
                if let Some(open) = open {
                    fields["state"] = json!(if *open { "open" } else { "closed" });
                }
                if fields.as_object().is_none_or(|o| o.is_empty()) {
                    return Err(invalid("Select at least one change"));
                }
                let resource = if matches!(target.kind, TargetKind::Issue(_)) {
                    "issues"
                } else {
                    "pulls"
                };
                (Method::PATCH, format!("/{resource}/{number}"), fields)
            }
            (Write::Comment { body }, TargetKind::Issue(_)) => {
                github::check_body(body, false)?;
                (
                    Method::POST,
                    format!("/issues/{number}/comments"),
                    json!({"body":body}),
                )
            }
            (
                Write::Review {
                    head,
                    path,
                    line,
                    left,
                    body,
                },
                TargetKind::Pull(_),
            ) => {
                check_head(head)?;
                let (url, payload) = ReviewAction::Comment {
                    commit: head,
                    file: path,
                    line: *line,
                    start: None,
                    left: *left,
                    body,
                }
                .payload(number)?;
                (
                    Method::POST,
                    format!("/pulls{url}"),
                    payload.ok_or_else(changed)?,
                )
            }
            (Write::Reply { head, parent, body }, TargetKind::Pull(_)) => {
                check_head(head)?;
                if !(1..=MAX_ID).contains(parent) {
                    return Err(changed());
                }
                let comment = self.json(&format!("/pulls/comments/{parent}"))?;
                if id(&comment["id"]) != Some(*parent)
                    || text(&comment["pull_request_url"]).is_none_or(|url| {
                        !url.eq_ignore_ascii_case(&format!("{}/pulls/{number}", self.base))
                    })
                    || !comment["in_reply_to_id"].is_null()
                {
                    return Err(changed());
                }
                let (url, payload) = ReviewAction::Reply {
                    comment: *parent,
                    body,
                }
                .payload(number)?;
                (
                    Method::POST,
                    format!("/pulls{url}"),
                    payload.ok_or_else(changed)?,
                )
            }
            (Write::Merge { head }, TargetKind::Pull(_)) => {
                check_head(head)?;
                github::check_no_stack(&item, github::STACK_MERGE)?;
                (
                    Method::PUT,
                    format!("/pulls/{number}/merge"),
                    json!({"sha":head,"merge_method":"merge"}),
                )
            }
            _ => return Err(changed()),
        };
        self.remaining()?;
        if !guard()? {
            return Err(changed());
        }
        let request = api_request(
            &self.client,
            method,
            &format!("{}{path}", self.base),
            "application/vnd.github+json",
            self.token,
        )
        .timeout(self.remaining()?);
        if let Write::ChangeComment { id, body: None, .. } = change {
            let response = request.send().map_err(|_| changed())?;
            if response.status() != reqwest::StatusCode::NO_CONTENT {
                return Err(changed());
            }
            return Ok(WriteReceipt { object: id, number });
        }
        let response = json_response(request.json(&payload).send().map_err(|_| changed())?)?;
        let confirmed = || {
            payload.as_object().is_some_and(|fields| {
                fields.iter().all(|(key, v)| {
                    response[key] == *v || key == "body" && v == "" && response[key].is_null()
                })
            })
        };
        let author = || id(&response["user"]["id"]) == Some(target.actor);
        match change {
            Write::ChangeComment { id, .. } => {
                if !verify_comment(&response, id) || !confirmed() {
                    return Err(changed());
                }
                Ok(WriteReceipt { object: id, number })
            }
            Write::Create { .. } => {
                let object = self.verify_item(&response, TargetKind::Create)?;
                if !author() || !confirmed() {
                    return Err(changed());
                }
                Ok(WriteReceipt {
                    object,
                    number: id(&response["number"]).ok_or_else(changed)?,
                })
            }
            Write::Edit { .. } => {
                let object = self.verify_item(&response, target.kind)?;
                if Some(object) != target.item
                    || !confirmed()
                    || matches!(target.kind, TargetKind::Pull(_))
                        && id(&response["base"]["repo"]["id"]) != Some(target.repository)
                {
                    return Err(changed());
                }
                Ok(WriteReceipt { object, number })
            }
            Write::Merge { .. } => {
                if response["merged"] != true {
                    return Err(changed());
                }
                require_head(text(&response["sha"]).ok_or_else(changed)?)?;
                Ok(WriteReceipt {
                    object: target.item.ok_or_else(changed)?,
                    number,
                })
            }
            _ => {
                let (field, resource) = if matches!(change, Write::Comment { .. }) {
                    ("issue_url", "issues")
                } else {
                    ("pull_request_url", "pulls")
                };
                let url = format!("{}/{resource}/{number}", self.base);
                if !author()
                    || response[field]
                        .as_str()
                        .is_none_or(|s| !s.eq_ignore_ascii_case(&url))
                    || response["body"] != payload["body"]
                {
                    return Err(changed());
                }
                if let Write::Reply { parent, .. } = change
                    && id(&response["in_reply_to_id"]) != Some(parent)
                {
                    return Err(changed());
                }
                if matches!(change, Write::Review { .. }) && !confirmed() {
                    return Err(changed());
                }
                Ok(WriteReceipt {
                    object: id(&response["id"]).ok_or_else(changed)?,
                    number,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests;
