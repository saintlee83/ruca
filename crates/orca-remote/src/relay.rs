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
    let mut socket =
        relay::connect(&route.cell_url, &format!("/v1/connect/{host}"), None, None).await?;
    relay::send(
        &mut socket,
        &json!({"type":"relay-auth","v":1,"mode":"connect","credential":token}),
    )
    .await?;
    let hello = relay::read(&mut socket).await?;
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
