//! The CLI and paired transport use the same JSON serialization and UTF-16 chunk boundaries.
use super::{Jira, key};
use reqwest::{Client, Request, header::ACCEPT};
use serde_json::Value;
use std::io;

pub const CHUNK_UNITS: usize = 256 * 1024;
pub const MAX_UNITS: usize = 32 * 1024 * 1024;

pub struct Payload {
    text: String,
    offset: usize,
}

impl Payload {
    pub fn new(value: &Value) -> io::Result<Self> {
        let text = serde_json::to_string(value)?;
        if text.encode_utf16().count() > MAX_UNITS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Jira payload exceeded the transfer limit",
            ));
        }
        Ok(Self { text, offset: 0 })
    }
}

impl Iterator for Payload {
    type Item = String;
    fn next(&mut self) -> Option<String> {
        let suffix = &self.text[self.offset..];
        if suffix.is_empty() {
            return None;
        }
        let mut units = 0;
        let len = suffix
            .char_indices()
            .find_map(|(offset, c)| {
                units += c.len_utf16();
                (units > CHUNK_UNITS).then_some(offset)
            })
            .unwrap_or(suffix.len());
        self.offset += len;
        Some(suffix[..len].to_owned())
    }
}

impl Jira {
    /// Encode a paired comment only while the operator's selected account still matches its approval.
    pub fn paired_comment_body(&self, approved: &Request, text: &str) -> io::Result<Value> {
        if approved.url().as_str() != self.endpoint
            || approved.headers().get(reqwest::header::AUTHORIZATION)
                != Some(&self.authorization()?)
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        self.text_body(text)
    }

    /// Pin a validated issue, tenant and authorization header before serving paired clients.
    pub fn paired_issue_request(
        &self,
        client: &Client,
        issue: &str,
    ) -> io::Result<(String, Request)> {
        let key = key(issue)?;
        let mut request = self.paired_site_request(client)?;
        request
            .url_mut()
            .path_segments_mut()
            .map_err(|_| io::Error::other("Invalid Jira site"))?
            .pop_if_empty()
            .push("issue")
            .push(&key);
        Ok((key, request))
    }

    /// Validate the tenant and capture credentials for fixed host-defined GET endpoints.
    pub fn paired_site_request(&self, client: &Client) -> io::Result<Request> {
        self.verify_tenant()?;
        client
            .get(&self.endpoint)
            .header(ACCEPT, "application/json")
            .header(reqwest::header::AUTHORIZATION, self.authorization()?)
            .build()
            .map_err(io::Error::other)
    }
}
