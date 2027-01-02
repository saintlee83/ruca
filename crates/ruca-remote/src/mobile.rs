//! Persist the pending profile in the platform keystore before calling `finish`.
//! This keeps the same replacement token across a timeout or interrupted exchange.
pub(super) mod artifacts;
use super::{Connection, Offer, Query};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::timeout;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileProfile {
    code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    proposed: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    relay: Option<RelayCredential>,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RelayCredential {
    token: String,
    install_request: String,
    version: Option<u64>,
}
impl MobileProfile {
    /// Public host identity and address label; neither contains an access credential.
    pub fn host_info(&self) -> Result<(String, String)> {
        let offer = Offer::read_for(self.code.as_bytes(), "mobile")?;
        Ok((
            offer.pinned_host_key(),
            offer.endpoint[url::Position::BeforeHost..url::Position::AfterPort].to_owned(),
        ))
    }
    /// Identify a local selection without putting a pairing credential in the view.
    pub fn selection_id(&self, label: &str) -> Result<String> {
        let offer = Offer::read_for(self.code.as_bytes(), "mobile")?;
        Ok(ruca_relay_client::hash(&serde_json::to_vec(&(
            offer.pinned_host_key(),
            offer.paired_device_id,
            label,
        ))?))
    }

    pub fn uses_relay(&self) -> bool {
        self.relay.is_some()
    }
    pub fn prepare(link: &str) -> Result<Self> {
        let offer = Offer::read_for(link.as_bytes(), "mobile")?;
        let mut bytes = [0u8; 24];
        getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("OS randomness is unavailable"))?;
        let relay = if let Some(relay) = &offer.relay {
            ensure!(relay.fresh(), "Mobile relay invite expired");
            use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
            let mut token = [0; 32];
            getrandom::fill(&mut token)
                .map_err(|_| anyhow::anyhow!("OS randomness is unavailable"))?;
            Some(RelayCredential {
                token: URL_SAFE_NO_PAD.encode(token),
                install_request: uuid::Uuid::new_v4().to_string(),
                version: None,
            })
        } else {
            None
        };
        Ok(Self {
            relay,
            code: offer.as_mobile_code(&offer.token),
            proposed: Some(bytes.iter().map(|b| format!("{b:02x}")).collect()),
        })
    }

    pub fn pending(&self) -> bool {
        self.proposed.is_some()
    }

    pub async fn finish(&self) -> Result<Self> {
        let proposed = self.proposed.as_deref().context("No pending pairing")?;
        ensure!(
            proposed.len() == 48
                && proposed
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "Invalid pending profile"
        );
        let offer = Offer::read_for(self.code.as_bytes(), "mobile")?;
        let replacement = offer.as_mobile_code(proposed);
        if let Some(credential) = &self.relay {
            return timeout(
                Duration::from_secs(35),
                self.finish_relay(offer, credential, proposed, &replacement),
            )
            .await
            .context("Mobile relay pairing timed out")?;
        }
        timeout(Duration::from_secs(20), async {
            let exchange = async {
                let mut conn = Connection::open(offer, false).await?;
                let status = conn.call(Query::Status.method(), None).await?;
                mobile_status(&status)?;
                if status["result"]["capabilities"]
                    .as_array()
                    .is_none_or(|caps| !caps.iter().any(|c| c == "pairing.ticket-exchange.v1"))
                {
                    return Ok(Self {
                        code: self.code.clone(),
                        proposed: None,
                        relay: None,
                    });
                }
                let reply = conn
                    .call(
                        "pairing.exchangeTicket",
                        Some(json!({"deviceToken":proposed})),
                    )
                    .await?;
                ensure!(
                    reply["ok"] == true
                        && reply["result"]["deviceId"]
                            .as_str()
                            .is_some_and(|id| !id.is_empty()),
                    "Pairing exchange refused"
                );
                Ok(Self {
                    code: replacement.clone(),
                    proposed: None,
                    relay: None,
                })
            }
            .await;
            if exchange.is_ok() {
                return exchange;
            }
            // A previous attempt may have promoted this persisted proposal before the app stopped.
            let recovered = Self {
                code: replacement,
                proposed: None,
                relay: None,
            };
            if let Ok(status) = recovered.inspect(Query::Status).await
                && mobile_status(&status).is_ok()
            {
                return Ok(recovered);
            }
            exchange
        })
        .await
        .context("Mobile pairing timed out")?
    }

    async fn finish_relay(
        &self,
        offer: Offer,
        credential: &RelayCredential,
        proposed: &str,
        replacement: &str,
    ) -> Result<Self> {
        let exchange = async {
            let expected_device = offer.paired_device_id.clone();
            let (mut conn, _) = super::relay::open(offer, None).await?;
            let status = conn.call("status.get", None).await?;
            mobile_status(&status)?;
            ensure!(
                expected_device
                    .as_deref()
                    .is_none_or(|id| status["result"]["pairedDeviceId"] == id),
                "Mobile device identity mismatch"
            );
            let supports_exchange = status["result"]["capabilities"]
                .as_array()
                .is_some_and(|caps| caps.iter().any(|v| v == "pairing.ticket-exchange.v1"));
            if supports_exchange {
                let reply = conn
                    .call(
                        "pairing.exchangeTicket",
                        Some(json!({"deviceToken": proposed})),
                    )
                    .await?;
                ensure!(
                    reply["ok"] == true && reply["result"]["deviceId"].is_string(),
                    "Mobile ticket exchange failed"
                );
            }
            let params = json!({
                "reqId": credential.install_request,
                "newResumeTokenHash": ruca_relay_client::hash(credential.token.as_bytes())
            });
            let installed = conn.call("pairing.provisionRelay", Some(params)).await?;
            let result = &installed["result"];
            ensure!(
                installed["ok"] == true
                    && result["v"] == 1
                    && result["reqId"] == credential.install_request
                    && result["authorizationMode"] == "relay-basis",
                "Relay credential installation failed"
            );
            let version = result["currentVersion"]
                .as_u64()
                .filter(|v| *v > 0)
                .context("Missing relay credential version")?;
            Ok::<_, anyhow::Error>(Self {
                code: if supports_exchange {
                    replacement.into()
                } else {
                    self.code.clone()
                },
                proposed: None,
                relay: Some(RelayCredential {
                    version: Some(version),
                    ..credential.clone()
                }),
            })
        }
        .await;
        if exchange.is_ok() {
            return exchange;
        }
        // A lost acknowledgement after the durable install can be recovered with the persisted proposal.
        for code in [replacement, self.code.as_str()] {
            let offer = Offer::read_for(code.as_bytes(), "mobile")?;
            if let Ok((mut conn, hello)) =
                super::relay::open(offer, Some((&credential.token, None))).await
            {
                let reply = conn
                    .call(
                        "pairing.getEndpoints",
                        Some(json!({"installReqId":credential.install_request})),
                    )
                    .await?;
                let installed = &reply["result"]["installStatus"];
                let version = hello["acceptedCredentialVersion"].as_u64();
                if installed["state"] == "committed"
                    && version.is_some()
                    && installed["result"]["currentVersion"].as_u64() == version
                {
                    return Ok(Self {
                        code: code.into(),
                        proposed: None,
                        relay: Some(RelayCredential {
                            version,
                            ..credential.clone()
                        }),
                    });
                }
            }
        }
        exchange
    }
    async fn connection(&self) -> Result<Connection> {
        ensure!(!self.pending(), "Finish mobile pairing first");
        let offer = Offer::read_for(self.code.as_bytes(), "mobile")?;
        let conn = if let Some(c) = &self.relay {
            let version = c
                .version
                .filter(|v| *v > 0)
                .context("Missing paired relay version")?;
            let (mut conn, _) = super::relay::open(offer, Some((&c.token, Some(version)))).await?;
            let req = uuid::Uuid::new_v4().to_string();
            let confirmed = conn
                .call(
                    "pairing.getEndpoints",
                    Some(json!({"resumeConfirmReqId":req})),
                )
                .await?;
            ensure!(
                confirmed["ok"] == true
                    && confirmed["result"]["resumeConfirmation"]["reqId"] == req,
                "Relay resume confirmation failed"
            );
            conn
        } else {
            Connection::open(offer, false).await?
        };
        Ok(conn)
    }

    pub async fn inspect(&self, query: Query) -> Result<Value> {
        timeout(Duration::from_secs(15), async {
            self.connection().await?.call(query.method(), None).await
        })
        .await
        .context("Mobile request timed out")?
    }
}

fn mobile_status(reply: &Value) -> Result<()> {
    ensure!(
        reply["ok"] == true && reply["result"]["deviceScope"] == "mobile",
        "The answering host must confirm a mobile-scoped credential"
    );
    Ok(())
}
