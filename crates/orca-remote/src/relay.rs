//! Open the mobile relay leg before negotiating pinned paired v2 encryption.
use super::{Connection, Offer, Query};
use anyhow::{Context, Result, ensure};
use orca_relay_client as relay;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;
#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RelayOffer {
    pub v: u8,
    pub director_url: String,
    pub cell_url: String,
    pub assignment_epoch: u64,
    pub relay_host_id: String,
    pub invite_token: String,
    pub invite_expires_at: i64,
    pub e2ee_framing: u8,
}
impl RelayOffer {
    pub fn validate(&self, key: &[u8; 32]) -> Result<()> {
        relay::origin(&self.director_url)?;
        relay::origin(&self.cell_url)?;
        ensure!(
            self.v == 1
                && self.e2ee_framing == 2
                && self.assignment_epoch <= 9_007_199_254_740_991
                && self.relay_host_id == relay::hash(key)[..16]
                && relay::credential(&self.invite_token),
            "Invalid mobile relay offer"
        );
        Ok(())
    }
    pub fn fresh(&self) -> bool {
        let now = relay::now();
        self.invite_expires_at > now && self.invite_expires_at <= now + 630000
    }
    fn moved<'a>(&self, reply: &'a Value) -> Result<&'a str> {
        let epoch = reply["assignmentEpoch"]
            .as_u64()
            .context("Missing relay assignment epoch")?;
        let cell = reply["cellUrl"]
            .as_str()
            .context("Missing assigned relay origin")?;
        relay::origin(cell)?;
        ensure!(
            reply["v"] == 1
                && (self.assignment_epoch..=9_007_199_254_740_991).contains(&epoch)
                && (epoch != self.assignment_epoch || cell == self.cell_url),
            "Stale or conflicting relay assignment"
        );
        Ok(cell)
    }
    async fn resume_origin(&self, token: &str) -> Result<String> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let mut builder = reqwest::Client::builder()
            .https_only(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(Duration::from_secs(4));
        if let Some(path) = std::env::var_os("ORCA_RELAY_CA_FILE") {
            let certs = reqwest::Certificate::from_pem_bundle(&std::fs::read(path)?)?;
            ensure!(!certs.is_empty(), "Empty relay CA file");
            builder = builder.tls_certs_only(certs);
        } else {
            // The mobile Rust transport already uses Mozilla roots for its WebSockets.
            // Use the same trust for HTTPS without requiring a Java verifier at startup.
            #[cfg(any(target_os = "android", target_os = "ios"))]
            {
                let roots = rustls::RootCertStore::from_iter(
                    webpki_roots::TLS_SERVER_ROOTS.iter().cloned(),
                );
                let tls = rustls::ClientConfig::builder()
                    .with_root_certificates(roots)
                    .with_no_client_auth();
                builder = builder.tls_backend_preconfigured(tls);
            }
        }
        let response = builder
            .build()?
            .post(format!("{}/v1/resolve", self.director_url))
            .json(&json!({"v":1,"relayHostId":self.relay_host_id,"resumeToken":token}))
            .send()
            .await;
        let mut response = match response {
            Ok(r) if r.status().is_server_error() => return Ok(self.cell_url.clone()),
            Err(_) => return Ok(self.cell_url.clone()),
            Ok(r) => r,
        };
        ensure!(
            response.status() == reqwest::StatusCode::OK,
            "Relay director refused the resume credential"
        );
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            ensure!(
                bytes.len() + chunk.len() <= 8192,
                "Oversize relay assignment"
            );
            bytes.extend_from_slice(&chunk);
        }
        let reply: Value = serde_json::from_slice(&bytes)?;
        ensure!(
            reply["leaseExpiresAt"]
                .as_i64()
                .is_some_and(|t| t > relay::now()),
            "Expired relay assignment"
        );
        Ok(self.moved(&reply)?.to_owned())
    }
}
pub(crate) async fn open(
    offer: Offer,
    resume: Option<(&str, Option<u64>)>,
) -> Result<(Connection, Value)> {
    let route = offer.relay.as_ref().context("Missing mobile relay offer")?;
    let host = route.relay_host_id.clone();
    let (token, kind) = match resume {
        Some((token, _)) => {
            ensure!(relay::credential(token), "Invalid resume credential");
            (token, "resume")
        }
        None => {
            ensure!(route.fresh(), "Mobile relay invite expired");
            (route.invite_token.as_str(), "invite")
        }
    };
    let request = json!({"type":"relay-auth","v":1,"mode":"connect","credential":token});
    let path = format!("/v1/connect/{host}");
    let cell = if resume.is_some() && route.director_url != route.cell_url {
        route.resume_origin(token).await?
    } else {
        route.cell_url.clone()
    };
    let connect = async |origin: &str| -> Result<(relay::Socket, Value)> {
        let mut socket = relay::connect(origin, &path, None, None).await?;
        relay::send(&mut socket, &request).await?;
        let hello = relay::read(&mut socket).await?;
        Ok((socket, hello))
    };
    let (socket, hello) = match connect(&cell).await {
        Ok(pair) => pair,
        Err(_) if resume.is_none() && route.director_url != cell => {
            let (_, moved) = connect(&route.director_url).await?;
            ensure!(
                moved["type"] == "relay-moved",
                "Relay director refused the invite"
            );
            connect(route.moved(&moved)?).await?
        }
        Err(e) => return Err(e),
    };
    ensure!(
        hello["type"] == "relay-hello" && hello["ok"] == true && hello["credentialKind"] == kind,
        "Relay credential or host unavailable"
    );
    if let Some((_, version)) = resume {
        ensure!(
            hello["acceptedCredentialVersion"]
                .as_u64()
                .is_some_and(|n| n > 0 && version.is_none_or(|v| v == n)),
            "Relay credential version changed"
        );
    }
    let conn = Connection::handshake_for(
        socket,
        offer,
        false,
        orca_transport::paired::Transport::Relay(&host),
    )
    .await?;
    Ok((conn, hello))
}
/// Inspect using a mobile invite without storing a paired profile or sending CLI scope.
pub async fn inspect(link: &str, query: Query) -> Result<Value> {
    let offer = Offer::read_for(link.as_bytes(), "mobile")?;
    tokio::time::timeout(Duration::from_secs(20), async move {
        let expected_device = offer.paired_device_id.clone();
        let (mut conn, _) = open(offer, None).await?;
        let status = conn.call("status.get", None).await?;
        ensure!(
            status["ok"] == true
                && status["result"]["deviceScope"] == "mobile"
                && expected_device
                    .as_deref()
                    .is_none_or(|v| status["result"]["pairedDeviceId"] == v),
            "Host did not confirm mobile scope"
        );
        match query {
            Query::Status => Ok(status),
            _ => conn.call(query.method(), None).await,
        }
    })
    .await
    .context("Mobile relay request timed out")?
}
