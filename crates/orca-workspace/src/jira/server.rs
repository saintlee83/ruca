use super::{Jira, Value, invalid, io, json};
use reqwest::{Url, header::HeaderValue};

/// Validate an explicitly configured HTTPS instance and its optional servlet context.
pub fn server_site(input: &str) -> io::Result<String> {
    let raw = input
        .strip_prefix("https://")
        .ok_or_else(|| invalid("Expected an HTTPS Jira Server URL"))?;
    let (authority, context) = raw.split_once('/').unwrap_or((raw, ""));
    let url = crate::api::https_authority(authority)?;
    let context = context.strip_suffix('/').unwrap_or(context);
    if (!context.is_empty()
        && !context.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-' | b'~'))
        }))
        || raw.ends_with("//")
        || input.len() > 1024
    {
        return Err(invalid(
            "Expected a Jira context path with plain directory names",
        ));
    }
    let origin = url.origin().ascii_serialization();
    Ok(if context.is_empty() {
        origin
    } else {
        format!("{origin}/{context}")
    })
}

impl Jira {
    pub(super) fn server(site: &str, token: String, selected: Option<&str>) -> io::Result<Self> {
        let site = server_site(site)?;
        if selected.is_some_and(|s| s != site) {
            return Err(invalid(
                "--site does not match the configured Jira Server URL",
            ));
        }
        if token.is_empty() || !token.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err(invalid("Invalid Jira personal access token"));
        }
        Ok(Self {
            endpoint: format!("{site}/rest/api/2"),
            site,
            token,
            cloud: None,
            email: None,
            client: crate::api::client()?,
            tenant_verified: Default::default(),
        })
    }
    pub(super) fn is_server(&self) -> bool {
        self.email.is_none()
    }
    pub(super) fn authorization(&self) -> io::Result<HeaderValue> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let raw = match &self.email {
            Some(email) => format!(
                "Basic {}",
                STANDARD.encode(format!("{email}:{}", self.token))
            ),
            None => format!("Bearer {}", self.token),
        };
        let mut header =
            HeaderValue::from_str(&raw).map_err(|_| invalid("Invalid Jira credentials"))?;
        header.set_sensitive(true);
        Ok(header)
    }
    pub(super) fn text_body(&self, text: &str) -> io::Result<Value> {
        if self.is_server() {
            if text.trim().is_empty() || text.len() > 65536 {
                return Err(invalid("Expected 1 to 65536 bytes of Jira body text"));
            }
            return Ok(text.into());
        }
        super::adf(text)
    }
    pub(super) fn server_page(&self, route: &str, start: u32, limit: u32) -> io::Result<Value> {
        let all = self.get(route, &[])?;
        let all = all
            .as_array()
            .ok_or_else(|| invalid("Invalid Jira Server directory"))?;
        let limit = limit.clamp(1, 100) as usize;
        let rows = all
            .iter()
            .skip(start as usize)
            .take(limit)
            .collect::<Vec<_>>();
        Ok(
            json!({"startAt":start,"maxResults":limit,"total":all.len(),"isLast":start as usize + rows.len() >= all.len(),"values":rows}),
        )
    }
    pub(super) fn image_url(&self, id: &str, filename: &str) -> io::Result<Url> {
        if !self.is_server() {
            return Url::parse(&format!(
                "{}/attachment/content/{id}?redirect=false",
                self.endpoint
            ))
            .map_err(io::Error::other);
        }
        if filename.is_empty()
            || matches!(filename, "." | "..")
            || filename.contains(['/', '\\'])
            || filename.chars().any(char::is_control)
        {
            return Err(invalid("Invalid Jira Server attachment filename"));
        }
        let mut url = Url::parse(&self.site).map_err(io::Error::other)?;
        url.path_segments_mut()
            .map_err(|_| invalid("Invalid Jira Server URL"))?
            .pop_if_empty()
            .extend(["secure", "attachment", id, filename]);
        Ok(url)
    }
}
