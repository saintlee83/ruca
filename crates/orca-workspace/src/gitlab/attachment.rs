//! GitLab Markdown uploads are project-scoped. Publishing an issue attachment is two writes.
//! A successful upload followed by an unconfirmed note returns its upload ID and reusable Markdown.
use super::{GitLab, Resource, api, body, invalid};
use reqwest::blocking::multipart::{Form, Part};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
};
const MAX: u64 = 8 * 1024 * 1024;

impl GitLab {
    pub fn attach_to_issue(&self, selector: &str, file: &Path) -> io::Result<Value> {
        let token = self.token.as_ref().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Configure a token to publish a GitLab issue attachment",
            )
        })?;
        let iid = self.iid(Resource::Issue, selector)?;
        let name=file.file_name().and_then(|n|n.to_str()).filter(|s|!s.is_empty() && s.len()<=255 && !s.chars().any(|c|c.is_control() || matches!(c,'/'|'\\'|'"'))).ok_or_else(||invalid("Expected a UTF-8 file name without path separators, quotes or control characters"))?;
        let info = file.metadata()?;
        if !info.is_file() || !(1..=MAX).contains(&info.len()) {
            return Err(invalid(
                "Select an ordinary file containing 1 byte to 8 MiB",
            ));
        }
        let mut bytes = Vec::new();
        File::open(file)?.take(MAX + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != info.len() {
            return Err(invalid("Attachment size changed while reading the file"));
        }
        let project = self.project_id()?;
        let issue = self.show(Resource::Issue, selector)?;
        if issue["project_id"] != project {
            return Err(invalid("GitLab returned a different issue project"));
        }
        let issue_id = issue["id"]
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or_else(|| invalid("GitLab returned no global issue ID"))?;
        let part = Part::bytes(bytes)
            .file_name(name.to_owned())
            .mime_str("application/octet-stream")
            .map_err(io::Error::other)?;
        let response=self.client.post(self.url(&["uploads"])).header("PRIVATE-TOKEN",token.clone()).multipart(Form::new().part("file",part)).send().map_err(|_|io::Error::other("GitLab upload outcome unverified after connection failure; inspect project uploads before retrying"))?;
        if response.status().as_u16() != 201 {
            return Err(io::Error::other(format!(
                "GitLab did not confirm the upload (HTTP {}). Inspect project uploads before retrying.",
                response.status().as_u16()
            )));
        }
        let uploaded:Value=api::read_json(response).map_err(|_|invalid("GitLab returned an unreadable upload confirmation; inspect project uploads before retrying"))?;
        let aid = uploaded["id"].as_u64().filter(|n| *n > 0).ok_or_else(|| {
            invalid("GitLab returned no upload ID; inspect project uploads before retrying")
        })?;
        let url = uploaded["url"].as_str().unwrap_or("");
        let scoped = || {
            invalid(format!(
                "GitLab upload {aid} returned an unexpected project path. Inspect it before attaching."
            ))
        };
        let parts = url
            .strip_prefix("/uploads/")
            .and_then(|s| s.split_once('/'))
            .ok_or_else(scoped)?;
        let encoded = parts.1.to_ascii_lowercase();
        if !matches!(parts.0.len(), 32 | 64)
            || !parts.0.bytes().all(|c| c.is_ascii_hexdigit())
            || parts.1.is_empty()
            || !parts
                .1
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | '%' | '~'))
            || matches!(parts.1, "." | "..")
            || ["%2f", "%5c", "%0a", "%0d", "%2e"]
                .iter()
                .any(|x| encoded.contains(x))
            || uploaded["full_path"] != format!("/-/project/{project}{url}")
        {
            return Err(scoped());
        }
        let label = name.replace('[', "\\[").replace(']', "\\]");
        let markdown = format!("[{label}](<{url}>)");
        body(&markdown, false)?;
        let unconfirmed = |reason: &str| {
            io::Error::other(format!(
                "GitLab uploaded file {aid}, but its issue note is unverified ({reason}). Inspect issue #{iid} before posting this link again: {markdown}"
            ))
        };
        let note = self
            .comment(Resource::Issue, selector, &markdown)
            .map_err(|e| unconfirmed(&e.to_string()))?;
        if note["id"].as_u64().is_none_or(|n| n == 0)
            || note["body"] != markdown
            || note["noteable_type"] != "Issue"
            || note["noteable_id"] != issue_id
            || note["noteable_iid"] != iid
        {
            return Err(unconfirmed(
                "response does not match this issue and Markdown",
            ));
        }
        Ok(
            json!({"project":self.project,"issueIid":iid,"uploadId":aid,"noteId":note["id"],"url":url,"markdown":markdown,"bytes":info.len()}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::{Reply, serve_raw};
    const REF: &str = "/uploads/0123456789abcdef0123456789abcdef/report.txt";
    fn local(origin: &str) -> GitLab {
        GitLab {
            instance: crate::gitlab::instance_origin("gitlab.com").unwrap(),
            base: reqwest::Url::parse(&format!("{origin}/api/v4/projects/org%2Ftest")).unwrap(),
            project: "org/test".into(),
            token: Some(reqwest::header::HeaderValue::from_static("local")),
            client: api::client().unwrap(),
        }
    }
    fn reply(status: u16, v: Value) -> Reply {
        (status, Vec::new(), serde_json::to_vec(&v).unwrap())
    }
    fn steps() -> Vec<Reply> {
        vec![
            reply(200, json!({"id":4,"path_with_namespace":"org/test"})),
            reply(200, json!({"id":19,"iid":3,"project_id":4})),
            reply(
                201,
                json!({"id":7,"url":REF,"full_path":format!("/-/project/4{REF}")}),
            ),
        ]
    }
    #[test]
    fn upload_and_note_have_distinct_verified_outcomes() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("report.txt");
        std::fs::write(&file, b"local\0sample").unwrap();
        let markdown = format!("[report.txt](<{REF}>)");
        let mut replies = steps();
        replies.push(reply(201,json!({"body":markdown,"id":45,"noteable_type":"Issue","noteable_id":19,"noteable_iid":3})));
        let (r, req) = serve_raw(replies, |o| local(o).attach_to_issue("#3", &file));
        assert_eq!(r.unwrap()["noteId"], 45);
        assert_eq!(req[2].target, "/api/v4/projects/org%2Ftest/uploads");
        assert!(req[2].headers.contains("multipart/form-data; boundary="));
        assert!(req[2].bytes.windows(12).any(|s| s == b"local\0sample"));
        assert!(req[2].headers.contains("private-token: local"));
        assert_eq!(req[3].target, "/api/v4/projects/org%2Ftest/issues/3/notes");
        assert_eq!(req[3].payload["body"], markdown);
        let mut replies = steps();
        replies.push(reply(503, json!({})));
        let (r, req) = serve_raw(replies, |o| local(o).attach_to_issue("#3", &file));
        let msg = r.unwrap_err().to_string();
        assert!(msg.contains("uploaded file 7") && msg.contains(REF));
        assert_eq!(req.len(), 4);
        let mut replies = steps();
        replies[2] = reply(
            201,
            json!({"id":7,"url":"https://external.test","full_path":"https://external.test"}),
        );
        let (r, req) = serve_raw(replies, |o| local(o).attach_to_issue("#3", &file));
        assert!(r.is_err());
        assert_eq!(req.len(), 3);
    }
}
