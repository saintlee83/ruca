use crate::invalid;
use reqwest::{blocking::Client, redirect::Policy};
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
        .user_agent(concat!("orca-rust/", env!("CARGO_PKG_VERSION")))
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
