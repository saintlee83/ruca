//! HTTPS origin validation and authenticated WebSocket transport shared by relay clients.
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::{SinkExt, StreamExt};
use ring::digest;
use rustls::{
    ClientConfig, RootCertStore,
    pki_types::{CertificateDer, pem::PemObject},
};
use serde_json::Value;
use std::{ffi::OsString, sync::Arc, time::Duration};
use tokio::{net::TcpStream, time::timeout};
use tokio_tungstenite::{
    Connector, MaybeTlsStream, WebSocketStream, connect_async_tls_with_config,
    tungstenite::{Message, client::IntoClientRequest, protocol::WebSocketConfig},
};
use url::Url;
pub type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
pub fn ca_file() -> Option<OsString> {
    ruca_env::var_os("RUCA_RELAY_CA_FILE")
}
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}
pub fn hash(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(digest::digest(&digest::SHA256, bytes))
}
pub fn origin(s: &str) -> Result<Url> {
    let u = Url::parse(s)?;
    ensure!(
        s.len() <= 2048 && u.scheme() == "https" && s == u.origin().ascii_serialization(),
        "Relay origin must be canonical HTTPS"
    );
    Ok(u)
}
pub fn credential(s: &str) -> bool {
    s.len() == 43
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}
pub async fn connect(
    base: &str,
    path: &str,
    bearer: Option<&str>,
    lease: Option<&str>,
) -> Result<Socket> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut u = origin(base)?;
    u.set_scheme("wss").unwrap();
    u.set_path(path);
    let mut req = u.as_str().into_client_request()?;
    if let Some(token) = bearer {
        req.headers_mut()
            .insert("authorization", format!("Bearer {token}").parse()?);
    }
    if let Some(lease) = lease {
        req.headers_mut()
            .insert("x-orca-relay-assignment-lease", lease.parse()?);
        req.headers_mut()
            .insert("x-orca-host-capabilities", "pending-conn-details".parse()?);
    }
    let connector = if let Some(file) = ca_file() {
        let mut roots = RootCertStore::empty();
        for cert in CertificateDer::pem_file_iter(file)? {
            roots.add(cert?)?
        }
        ensure!(!roots.is_empty(), "Empty relay CA file");
        Some(Connector::Rustls(Arc::new(
            ClientConfig::builder()
                .with_root_certificates(roots)
                .with_no_client_auth(),
        )))
    } else {
        None
    };
    let cfg = WebSocketConfig::default()
        .max_frame_size(Some(8 * 1024 * 1024))
        .max_message_size(Some(8 * 1024 * 1024));
    timeout(
        Duration::from_secs(8),
        connect_async_tls_with_config(req, Some(cfg), true, connector),
    )
    .await?
    .map(|r| r.0)
    .map_err(|_| anyhow::anyhow!("Relay WebSocket connection refused"))
}
pub async fn send(ws: &mut Socket, v: &Value) -> Result<()> {
    timeout(
        Duration::from_secs(5),
        ws.send(Message::text(v.to_string())),
    )
    .await??;
    Ok(())
}
pub async fn read(ws: &mut Socket) -> Result<Value> {
    loop {
        match ws.next().await.context("Relay disconnected")?? {
            Message::Text(s) if s.len() <= 64 * 1024 => return Ok(serde_json::from_str(&s)?),
            Message::Ping(_) => ws.flush().await?,
            Message::Pong(_) => {}
            _ => bail!("Relay closed the control channel"),
        }
    }
}
