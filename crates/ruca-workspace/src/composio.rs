//! Tool discovery and private connected-account management using the local operator's Composio project key.
pub mod paired;
use crate::{api, invalid};
use reqwest::{
    Url,
    blocking::{Client, RequestBuilder},
    header::HeaderValue,
};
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
// The hosted URL is intended for the named user. Provider link tokens and credentials are omitted.
#[derive(Deserialize, Serialize)]
pub struct ConnectLink {
    pub connected_account_id: String,
    pub expires_at: String,
    pub redirect_url: String,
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

fn is_private(sharing: &Option<Sharing>) -> bool {
    sharing
        .as_ref()
        .and_then(|scope| scope.account_type.as_deref())
        .is_none_or(|scope| scope == "PRIVATE")
}

fn text(value: &str, max: usize) -> io::Result<&str> {
    if value.trim().is_empty() || value.len() > max || value.chars().any(char::is_control) {
        return Err(invalid("Invalid Composio query or cursor"));
    }
    Ok(value)
}

/// Validate an exact tool or toolkit slug for lookup or local selection.
pub fn tool_slug(value: &str) -> io::Result<&str> {
    if !is_id(value) {
        return Err(invalid("Expected a Composio tool or toolkit slug"));
    }
    Ok(value)
}

fn is_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 160
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

/// Validate one named Composio user as used in private account filters.
pub fn named_user(value: &str) -> io::Result<&str> {
    let value = text(value, 256)?;
    if value.trim() != value || value.contains(',') {
        return Err(invalid("Choose a single Composio user ID"));
    }
    Ok(value)
}

fn hosted_url(value: &str) -> bool {
    value
        .strip_prefix("https://connect.composio.dev/link/")
        .is_some_and(|id| {
            !id.is_empty()
                && id.len() <= 2048
                && !matches!(id, "." | "..")
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~'))
        })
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

    fn endpoint(&self, path: &[&str]) -> Url {
        let mut url = self.origin.clone();
        url.path_segments_mut()
            .expect("fixed API origin")
            .extend(path.iter().copied());
        url
    }

    fn get<T: DeserializeOwned>(&self, path: &[&str], query: &[(&str, &str)]) -> io::Result<T> {
        let mut url = self.endpoint(path);
        url.query_pairs_mut().extend_pairs(query);
        self.send(self.client.get(url))
    }

    fn send<T: DeserializeOwned>(&self, request: RequestBuilder) -> io::Result<T> {
        let response = request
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
            filters.push(("toolkit_slug", tool_slug(s)?));
        }
        self.list("tools", &filters, page)
    }

    pub fn tool(&self, name: &str) -> io::Result<Value> {
        let data: Value = self.get(
            &["tools", tool_slug(name)?],
            &[("toolkit_versions", "latest")],
        )?;
        if data["slug"].as_str() != Some(name) {
            return Err(invalid("Unexpected tool in Composio response"));
        }
        Ok(data)
    }

    pub fn connect_link(&self, user_id: &str, auth_config_id: &str) -> io::Result<ConnectLink> {
        let user_id = named_user(user_id)?;
        if !is_id(auth_config_id) {
            return Err(invalid("Invalid Composio auth config ID"));
        }
        let body = serde_json::json!({"user_id": user_id, "auth_config_id": auth_config_id});
        let request = self
            .client
            .post(self.endpoint(&["connected_accounts", "link"]))
            .header("Content-Type", "application/json")
            .body(serde_json::to_vec(&body)?);
        let link: ConnectLink = self.send(request)?;
        if !is_private(&link.experimental)
            || !hosted_url(&link.redirect_url)
            || !is_id(&link.connected_account_id)
            || text(&link.expires_at, 64).is_err()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Unexpected Composio Connect Link response",
            ));
        }
        Ok(link)
    }

    pub fn connections(&self, user_id: &str, page: Page<'_>) -> io::Result<Listing<Connection>> {
        self.private_connections(user_id, None, page)
    }

    fn private_connections(
        &self,
        user_id: &str,
        account_id: Option<&str>,
        page: Page<'_>,
    ) -> io::Result<Listing<Connection>> {
        let user_id = named_user(user_id)?;
        let mut filters = vec![("user_ids", user_id), ("account_type", "PRIVATE")];
        if let Some(id) = account_id {
            if !is_id(id) {
                return Err(invalid("Invalid Composio connected account ID"));
            }
            filters.push(("connected_account_ids", id));
        }
        let result: Listing<Connection> = self.list("connected_accounts", &filters, page)?;
        for item in &result.items {
            if item.user_id != user_id
                || !is_private(&item.experimental)
                || account_id.is_some_and(|id| id != item.id)
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Composio returned a connection outside the requested user scope",
                ));
            }
        }
        Ok(result)
    }

    /// Check the exact account in the user's private listing before calling the ID-only endpoint.
    pub fn disconnect(&self, user_id: &str, account_id: &str) -> io::Result<()> {
        let matches = self.private_connections(
            user_id,
            Some(account_id),
            Page {
                limit: 2,
                cursor: None,
            },
        )?;
        if matches.items.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Private Composio connection not found for this user",
            ));
        }
        if matches.items.len() != 1 || matches.next_cursor.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Ambiguous Composio connection response",
            ));
        }
        #[derive(Deserialize)]
        struct Deleted {
            success: bool,
        }
        let result: Deleted = self.send(
            self.client
                .delete(self.endpoint(&["connected_accounts", account_id])),
        )?;
        if !result.success {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Composio did not confirm connection removal",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
