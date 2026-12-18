//! Google Workspace via explicit OAuth access tokens. Each operation has one fixed Google API origin.
use crate::{api, invalid};
use reqwest::{
    Method, Url,
    blocking::Client,
    header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderValue, IF_MATCH},
};
use serde_json::{Value, json};
use std::{env, io};
mod calendar;
mod files;
mod mail;
pub mod paired;
#[cfg(test)]
mod tests;
pub struct Google {
    client: Client,
    token: HeaderValue,
    #[cfg(test)]
    test_origin: Option<String>,
}
#[derive(Clone, Copy)]
enum Service {
    Gmail,
    Calendar,
    Drive,
    Docs,
    Sheets,
    People,
}
impl Service {
    fn url(self) -> &'static str {
        match self {
            Self::Gmail => "https://gmail.googleapis.com/gmail/v1",
            Self::Calendar => "https://www.googleapis.com/calendar/v3",
            Self::Drive => "https://www.googleapis.com/drive/v3",
            Self::Docs => "https://docs.googleapis.com/v1",
            Self::Sheets => "https://sheets.googleapis.com/v4",
            Self::People => "https://people.googleapis.com/v1",
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Gmail => "Gmail",
            Self::Calendar => "Google Calendar",
            Self::Drive => "Google Drive",
            Self::Docs => "Google Docs",
            Self::Sheets => "Google Sheets",
            Self::People => "Google People",
        }
    }
}
pub struct Page<'a> {
    pub limit: u32,
    pub cursor: Option<&'a str>,
}
impl Page<'_> {
    fn params(&self, limit_key: &str) -> io::Result<Vec<(String, String)>> {
        if !(1..=100).contains(&self.limit) {
            return Err(invalid("Expected a Google page size of 1 to 100"));
        }
        let mut params = vec![(limit_key.into(), self.limit.to_string())];
        if let Some(s) = self.cursor {
            opaque(s, 2048)?;
            params.push(("pageToken".into(), s.into()));
        }
        Ok(params)
    }
}
fn opaque(s: &str, max: usize) -> io::Result<&str> {
    if s.is_empty() || s.len() > max || s.chars().any(char::is_control) {
        Err(invalid("Invalid Google selector or text length"))
    } else {
        Ok(s)
    }
}
fn resource(s: &str) -> io::Result<&str> {
    if s.is_empty()
        || s.len() > 512
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'='))
    {
        return Err(invalid(
            "Expected an API resource ID using letters, digits, hyphens, underscores or equals signs",
        ));
    }
    Ok(s)
}
fn validate_title(s: &str) -> io::Result<&str> {
    opaque(s, 1024)?;
    if s.trim().is_empty() {
        Err(invalid("Supply a nonempty title"))
    } else {
        Ok(s)
    }
}
fn text(s: &str) -> io::Result<&str> {
    if s.is_empty() || s.len() > 262144 || s.contains('\0') {
        Err(invalid(
            "Expected 1 byte to 256 KiB of UTF-8 text without NUL",
        ))
    } else {
        Ok(s)
    }
}
fn uncertain(service: Service, e: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!(
        "{} write outcome unverified ({e}). Inspect the target before retrying.",
        service.name()
    ))
}
impl Google {
    pub fn from_env(key: &str) -> io::Result<Self> {
        if key.is_empty()
            || key.len() > 128
            || !key
                .bytes()
                .enumerate()
                .all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || i > 0 && b.is_ascii_digit())
        {
            return Err(invalid(
                "Expected an environment variable name for the Google OAuth token",
            ));
        }
        let token = env::var(key)
            .ok()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("Set {key} to a Google OAuth access token for this operation"),
                )
            })?;
        Self::new(&token)
    }
    fn new(token: &str) -> io::Result<Self> {
        if token.len() > 16_384 || token.bytes().any(|c| c.is_ascii_whitespace()) {
            return Err(invalid("Invalid Google OAuth access token"));
        }
        let mut header = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| invalid("Invalid Google OAuth access token"))?;
        header.set_sensitive(true);
        Ok(Self {
            client: api::client()?,
            token: header,
            #[cfg(test)]
            test_origin: None,
        })
    }
    fn request(
        &self,
        service: Service,
        method: Method,
        path: &[&str],
        params: &[(String, String)],
        body: Option<Value>,
        etag: Option<&str>,
    ) -> io::Result<Value> {
        let mut url = Url::parse(service.url()).unwrap();
        #[cfg(test)]
        if let Some(origin) = &self.test_origin {
            let mut test = Url::parse(origin).unwrap();
            test.set_path(url.path());
            url = test;
        }
        url.path_segments_mut()
            .expect("fixed hierarchical API")
            .extend(path.iter().copied());
        if !params.is_empty() {
            url.query_pairs_mut().extend_pairs(params);
        }
        let mut req = self
            .client
            .request(method, url)
            .header(AUTHORIZATION, self.token.clone())
            .header(ACCEPT, "application/json");
        if let Some(value) = etag {
            let t = opaque(value, 256)?;
            if t.len() < 3
                || !t.starts_with('"')
                || !t.ends_with('"')
                || !t[1..t.len() - 1]
                    .bytes()
                    .all(|c| c == b'!' || (b'#'..=b'~').contains(&c))
            {
                return Err(invalid(
                    "Expected the quoted event ETag returned by Google Calendar",
                ));
            }
            req = req.header(
                IF_MATCH,
                HeaderValue::from_str(t).map_err(|_| invalid("Invalid ETag"))?,
            );
        }
        let writing = body.is_some();
        let outcome = |e: io::Error| if writing { uncertain(service, e) } else { e };
        if let Some(data) = body {
            let bytes = serde_json::to_vec(&data)?;
            if bytes.len() > 1024 * 1024 {
                return Err(invalid("Google request body exceeds 1 MiB"));
            }
            req = req.header(CONTENT_TYPE, "application/json").body(bytes);
        }
        let res = req
            .send()
            .map_err(|e| outcome(io::Error::other(e.without_url())))?;
        if !res.status().is_success() {
            let code = res.status().as_u16();
            let detail = match code {
                401 => "access token rejected or expired",
                403 => "access, OAuth scope or quota denied",
                404 => "resource not found or inaccessible",
                409 | 412 => "resource or expected revision conflicts",
                429 => "rate limited",
                300..=399 => "unexpected redirect",
                _ => "request rejected",
            };
            let msg = format!("{} returned HTTP {code} ({detail})", service.name());
            let kind = match code {
                401 | 403 => io::ErrorKind::PermissionDenied,
                404 => io::ErrorKind::NotFound,
                409 => io::ErrorKind::AlreadyExists,
                429 => io::ErrorKind::WouldBlock,
                408 | 500..=599 => return Err(outcome(io::Error::other(msg))),
                _ => io::ErrorKind::InvalidInput,
            };
            return Err(io::Error::new(kind, msg));
        }
        api::read_json(res).map_err(outcome)
    }
    fn get(&self, svc: Service, path: &[&str], q: &[(String, String)]) -> io::Result<Value> {
        self.request(svc, Method::GET, path, q, None, None)
    }
    fn write(
        &self,
        svc: Service,
        method: Method,
        path: &[&str],
        q: &[(String, String)],
        body: Value,
        etag: Option<&str>,
    ) -> io::Result<Value> {
        self.request(svc, method, path, q, Some(body), etag)
    }
    pub fn contacts(&self, page: Page<'_>) -> io::Result<Value> {
        let mut params = page.params("pageSize")?;
        params.push((
            "personFields".into(),
            "names,emailAddresses,phoneNumbers".into(),
        ));
        self.get(Service::People, &["people", "me", "connections"], &params)
    }
    pub fn find_contacts(&self, query: &str) -> io::Result<Value> {
        let query = opaque(query, 200)?;
        let read = |q: &str| {
            self.get(
                Service::People,
                &["people:searchContacts"],
                &[
                    ("query".into(), q.into()),
                    (
                        "readMask".into(),
                        "names,emailAddresses,phoneNumbers".into(),
                    ),
                    ("pageSize".into(), "30".into()),
                ],
            )
        };
        // People documents a warmup request before search; this performs two reads only.
        read("")?;
        read(query)
    }
}
