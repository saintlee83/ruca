use crate::invalid;
use reqwest::{Url, blocking::Client, redirect::Policy};
use serde::de::DeserializeOwned;
use std::{
    io::{self, Read},
    time::Duration,
};

pub(super) fn client() -> io::Result<Client> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    Client::builder()
        .timeout(Duration::from_secs(30))
        .redirect(Policy::none())
        .retry(reqwest::retry::never())
        .user_agent(concat!("ruca/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(io::Error::other)
}

pub(super) fn read_json<T: DeserializeOwned>(source: impl Read) -> io::Result<T> {
    const MAX: usize = 8 * 1024 * 1024;
    let mut data = Vec::new();
    source.take(MAX as u64 + 1).read_to_end(&mut data)?;
    if data.len() > MAX {
        return Err(invalid("API response exceeds 8 MiB"));
    }
    Ok(serde_json::from_slice(&data)?)
}

pub fn https_authority(host: &str) -> io::Result<Url> {
    if host.is_empty()
        || host.len() > 260
        || host
            .bytes()
            .any(|c| !c.is_ascii_graphic() || matches!(c, b'/' | b'\\' | b'@' | b'?' | b'#' | b'%'))
    {
        return Err(invalid("Expected a HTTPS hostname or host:port"));
    }
    let url = Url::parse(&format!("https://{host}/"))
        .map_err(|_| invalid("Invalid HTTPS instance host"))?;
    if url.host_str().is_none() || host.ends_with(':') || url.port() == Some(0) {
        return Err(invalid("Invalid HTTPS instance host or port"));
    }
    let dns = url.host_str().unwrap();
    if !dns.starts_with('[')
        && dns.split('.').any(|part| {
            part.is_empty()
                || part.len() > 63
                || part.starts_with('-')
                || part.ends_with('-')
                || !part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
    {
        return Err(invalid("Invalid HTTPS hostname"));
    }
    Ok(url)
}
