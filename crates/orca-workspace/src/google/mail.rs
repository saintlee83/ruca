use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use std::collections::HashSet;
impl Google {
    pub fn gmail_list(&self, query: Option<&str>, page: Page<'_>) -> io::Result<Value> {
        let mut p = page.params("maxResults")?;
        if let Some(q) = query {
            p.push(("q".into(), opaque(q, 2048)?.into()));
        }
        self.get(Service::Gmail, &["users", "me", "messages"], &p)
    }
    pub fn gmail_get(&self, id: &str, full: bool) -> io::Result<Value> {
        let mut p = vec![(
            "format".into(),
            if full { "full" } else { "metadata" }.into(),
        )];
        if !full {
            for k in ["From", "To", "Subject", "Date"] {
                p.push(("metadataHeaders".into(), k.into()));
            }
        }
        let v = self.get(
            Service::Gmail,
            &["users", "me", "messages", resource(id)?],
            &p,
        )?;
        if v["id"] != id {
            return Err(invalid("Gmail returned a different message"));
        }
        Ok(v)
    }
    pub fn gmail_labels(&self) -> io::Result<Value> {
        self.get(Service::Gmail, &["users", "me", "labels"], &[])
    }
    pub fn gmail_modify(&self, id: &str, add: &[String], remove: &[String]) -> io::Result<Value> {
        let mut ids = HashSet::new();
        if add.len() + remove.len() == 0 || add.len() + remove.len() > 40 {
            return Err(invalid("Select one to 40 Gmail label IDs"));
        }
        for id in add.iter().chain(remove) {
            resource(id)?;
            if !ids.insert(id) {
                return Err(invalid("Duplicate or conflicting Gmail label IDs"));
            }
        }
        let r = self.write(
            Service::Gmail,
            Method::POST,
            &["users", "me", "messages", resource(id)?, "modify"],
            &[],
            json!({"addLabelIds":add,"removeLabelIds":remove}),
            None,
        )?;
        if r["id"] != id
            || r["labelIds"].as_array().is_none_or(|labels| {
                add.iter().any(|s| !labels.iter().any(|l| l == s.as_str()))
                    || remove
                        .iter()
                        .any(|s| labels.iter().any(|l| l == s.as_str()))
            })
        {
            return Err(uncertain(
                Service::Gmail,
                "message labels differ from the request",
            ));
        }
        Ok(r)
    }
    pub fn gmail_draft(&self, rfc822: &[u8]) -> io::Result<Value> {
        if rfc822.is_empty()
            || rfc822.len() > 256 * 1024
            || !(rfc822.windows(4).any(|c| c == b"\r\n\r\n")
                || rfc822.windows(2).any(|c| c == b"\n\n"))
        {
            return Err(invalid(
                "Supply a complete RFC 5322 message containing headers and a body, up to 256 KiB",
            ));
        }
        let r = self.write(
            Service::Gmail,
            Method::POST,
            &["users", "me", "drafts"],
            &[],
            json!({"message":{"raw":URL_SAFE_NO_PAD.encode(rfc822)}}),
            None,
        )?;
        if r["id"].as_str().is_none_or(str::is_empty)
            || r["message"]["id"].as_str().is_none_or(str::is_empty)
        {
            return Err(uncertain(Service::Gmail, "missing draft or message ID"));
        }
        Ok(r)
    }
}
