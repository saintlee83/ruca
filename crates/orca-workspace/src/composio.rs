//! Read-only discovery using the local operator's Composio project key.
use crate::{api, invalid};
use reqwest::{Url, blocking::Client, header::HeaderValue};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{env, io};

pub struct Composio {
    client: Client,
    origin: Url,
    key: HeaderValue,
}

pub struct Page<'a> {
    pub limit: u16,
    pub cursor: Option<&'a str>,
}

#[derive(Deserialize, Serialize)]
pub struct Listing<T> {
    pub items: Vec<T>,
    pub next_cursor: Option<String>,
}

// A connected account can carry OAuth tokens and connection parameters. Only deserialize public metadata.
#[derive(Deserialize, Serialize)]
pub struct Connection {
    pub id: String,
    pub user_id: String,
    pub status: String,
    pub toolkit: Toolkit,
    #[serde(skip_serializing)]
    experimental: Option<Sharing>,
}
#[derive(Deserialize, Serialize)]
pub struct Toolkit {
    pub slug: String,
}
#[derive(Deserialize)]
struct Sharing {
    account_type: Option<String>,
}

fn text(value: &str, max: usize) -> io::Result<&str> {
    if value.trim().is_empty() || value.len() > max || value.chars().any(char::is_control) {
        return Err(invalid("Invalid Composio query or cursor"));
    }
    Ok(value)
}

fn slug(value: &str) -> io::Result<&str> {
    if value.is_empty()
        || value.len() > 160
        || !value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
    {
        return Err(invalid("Expected a Composio tool or toolkit slug"));
    }
    Ok(value)
}

impl Composio {
    pub fn from_env() -> io::Result<Self> {
        let key = env::var("COMPOSIO_API_KEY").map_err(|_| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Set COMPOSIO_API_KEY to the selected project's API key",
            )
        })?;
        Self::new(&key)
    }

    fn new(value: &str) -> io::Result<Self> {
        if value.is_empty() || value.len() > 8192 || !value.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(invalid("Invalid Composio project API key"));
        }
        let mut key = HeaderValue::from_str(value)
            .map_err(|_| invalid("Invalid Composio project API key"))?;
        key.set_sensitive(true);
        Ok(Self {
            client: api::client()?,
            origin: Url::parse("https://backend.composio.dev/api/v3").unwrap(),
            key,
        })
    }

    fn get<T: DeserializeOwned>(&self, path: &[&str], query: &[(&str, &str)]) -> io::Result<T> {
        let mut url = self.origin.clone();
        url.path_segments_mut()
            .expect("fixed API origin")
            .extend(path.iter().copied());
        url.query_pairs_mut().extend_pairs(query);
        let response = self
            .client
            .get(url)
            .header("x-api-key", self.key.clone())
            .header("Accept", "application/json")
            .send()
            .map_err(|e| io::Error::other(e.without_url()))?;
        let status = response.status();
        if !status.is_success() {
            let kind = match status.as_u16() {
                401 | 403 => io::ErrorKind::PermissionDenied,
                404 => io::ErrorKind::NotFound,
                _ => io::ErrorKind::Other,
            };
            return Err(io::Error::new(
                kind,
                format!("Composio request returned HTTP {}", status.as_u16()),
            ));
        }
        api::read_json(response).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid or oversized Composio response",
            )
        })
    }

    fn list<T: DeserializeOwned>(
        &self,
        path: &str,
        filters: &[(&str, &str)],
        page: Page<'_>,
    ) -> io::Result<Listing<T>> {
        if !(1..=100).contains(&page.limit) {
            return Err(invalid("Choose a page size of 1 to 100"));
        }
        let limit = page.limit.to_string();
        let mut query = filters.to_vec();
        query.push(("limit", &limit));
        if let Some(cursor) = page.cursor {
            query.push(("cursor", text(cursor, 2048)?));
        }
        let result: Listing<T> = self.get(&[path], &query)?;
        if result.items.len() > usize::from(page.limit) {
            return Err(invalid("Composio returned too many items"));
        }
        if let Some(cursor) = &result.next_cursor {
            text(cursor, 2048)?;
        }
        Ok(result)
    }

    pub fn toolkits(&self, search: Option<&str>, page: Page<'_>) -> io::Result<Listing<Value>> {
        let mut filters = Vec::new();
        if let Some(s) = search {
            filters.push(("search", text(s, 512)?));
        }
        self.list("toolkits", &filters, page)
    }

    pub fn tools(
        &self,
        query: Option<&str>,
        toolkit: Option<&str>,
        page: Page<'_>,
    ) -> io::Result<Listing<Value>> {
        let mut filters = vec![("toolkit_versions", "latest")];
        if let Some(s) = query {
            filters.push(("query", text(s, 512)?));
        }
        if let Some(s) = toolkit {
            filters.push(("toolkit_slug", slug(s)?));
        }
        self.list("tools", &filters, page)
    }

    pub fn tool(&self, name: &str) -> io::Result<Value> {
        let data: Value = self.get(&["tools", slug(name)?], &[("toolkit_versions", "latest")])?;
        if data["slug"].as_str() != Some(name) {
            return Err(invalid("Unexpected tool in Composio response"));
        }
        Ok(data)
    }

    pub fn connections(&self, user_id: &str, page: Page<'_>) -> io::Result<Listing<Connection>> {
        let user_id = text(user_id, 256)?;
        if user_id.trim() != user_id || user_id.contains(',') {
            return Err(invalid("Choose a single Composio user ID"));
        }
        let result: Listing<Connection> = self.list(
            "connected_accounts",
            &[("user_ids", user_id), ("account_type", "PRIVATE")],
            page,
        )?;
        for item in &result.items {
            let scope = item
                .experimental
                .as_ref()
                .and_then(|e| e.account_type.as_deref());
            if item.user_id != user_id || scope.is_some_and(|s| s != "PRIVATE") {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Composio returned a connection outside the requested user scope",
                ));
            }
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests;
