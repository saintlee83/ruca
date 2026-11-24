//! Shared v2 access-link parsing. Relay routing is interpreted by the caller after scope validation.
use anyhow::{Result, anyhow, ensure};
use base64::{
    Engine, alphabet,
    engine::{
        GeneralPurpose,
        general_purpose::{NO_PAD, STANDARD},
    },
};
use serde::{
    Deserialize,
    de::{DeserializeOwned, IgnoredAny},
};
use std::io::Read;
use url::{Host, Url};

pub struct ParsedOffer<R = IgnoredAny> {
    pub endpoint: Url,
    pub key: [u8; 32],
    pub relay: Option<R>,
    pub paired_device_id: Option<String>,
    pub token: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", bound(deserialize = "R: Deserialize<'de>"))]
struct WireOffer<R> {
    v: u8,
    endpoint: String,
    public_key_b64: String,
    device_token: String,
    #[serde(default, deserialize_with = "present")]
    scope: Option<String>,
    #[serde(default, deserialize_with = "present")]
    relay: Option<R>,
    #[serde(default, deserialize_with = "present")]
    paired_device_id: Option<String>,
}

fn present<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    value: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(value).map(Some)
}

impl ParsedOffer<IgnoredAny> {
    pub fn runtime(input: impl Read) -> Result<Self> {
        Self::read_for(input, "runtime")
    }
}

impl<R: DeserializeOwned> ParsedOffer<R> {
    pub fn read_for(input: impl Read, scope: &str) -> Result<Self> {
        ensure!(
            matches!(scope, "runtime" | "mobile"),
            "Unknown pairing scope"
        );
        const MAX_CODE: usize = 128 * 1024;
        const MAX_INPUT: usize = MAX_CODE + 1024;
        let mut text = String::new();
        input
            .take((MAX_INPUT + 1) as u64)
            .read_to_string(&mut text)?;
        ensure!(text.len() <= MAX_INPUT, "Pairing link is too long");
        let text = text.trim();
        let code = if text
            .get(..7)
            .is_some_and(|s| s.eq_ignore_ascii_case("ruca://") || s.eq_ignore_ascii_case("orca://"))
        {
            let link = Url::parse(text)?;
            ensure!(
                link.host_str() == Some("pair")
                    && matches!(link.path(), "" | "/")
                    && link.username().is_empty()
                    && link.password().is_none()
                    && link.port().is_none(),
                "Invalid pairing link"
            );
            link.query_pairs()
                .find(|(k, v)| k == "code" && !v.is_empty())
                .map(|(_, v)| v.into_owned())
                .or_else(|| link.fragment().map(str::to_owned))
                .ok_or_else(|| anyhow!("Missing pairing code"))?
        } else {
            text.to_owned()
        };
        ensure!(code.len() <= MAX_CODE, "Pairing code is too long");
        let unpadded = code.trim_end_matches('=');
        ensure!(code.len() - unpadded.len() <= 2, "Invalid pairing code");
        let base64 = GeneralPurpose::new(
            &alphabet::STANDARD,
            NO_PAD.with_decode_allow_trailing_bits(true),
        );
        let wire = base64
            .decode(unpadded.replace('-', "+").replace('_', "/"))
            .map_err(|_| anyhow!("Invalid pairing code"))?;
        let offer: WireOffer<R> =
            serde_json::from_slice(&wire).map_err(|_| anyhow!("Invalid pairing offer"))?;
        ensure!(
            offer.v == 2
                && (offer.relay.is_none() || scope == "mobile")
                && offer.scope.as_deref().is_none_or(|value| value == scope),
            "A direct {scope} pairing link is required"
        );
        ensure!(
            offer
                .paired_device_id
                .as_deref()
                .is_none_or(|id| (1..=128).contains(&id.encode_utf16().count())),
            "Invalid paired device ID"
        );
        ensure!(
            !offer.device_token.is_empty()
                && offer.device_token.encode_utf16().count() <= 64 * 1024,
            "Invalid device token"
        );
        ensure!(
            offer.endpoint.len() <= 16 * 1024
                && !offer.endpoint.chars().any(|c| c.is_ascii_control()),
            "Invalid endpoint"
        );
        let endpoint = Url::parse(&offer.endpoint).map_err(|_| anyhow!("Invalid endpoint"))?;
        ensure!(
            matches!(endpoint.scheme(), "ws" | "wss"),
            "Expected a WebSocket endpoint"
        );
        let valid_host = match endpoint.host() {
            Some(Host::Domain(domain)) => domain != "*",
            Some(Host::Ipv4(ip)) => !ip.is_unspecified(),
            Some(Host::Ipv6(ip)) => {
                !ip.is_unspecified() && !ip.to_ipv4_mapped().is_some_and(|v| v.is_unspecified())
            }
            None => false,
        };
        ensure!(
            valid_host
                && endpoint.username().is_empty()
                && endpoint.password().is_none()
                && endpoint.fragment().is_none()
                && endpoint.port() != Some(0),
            "Invalid runtime WebSocket endpoint"
        );
        let key = STANDARD
            .decode(&offer.public_key_b64)
            .ok()
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| anyhow!("Invalid pinned host public key"))?;
        if offer.relay.is_some() {
            ensure!(
                STANDARD.encode(key) == offer.public_key_b64,
                "Noncanonical relay host key"
            );
        }
        Ok(Self {
            relay: offer.relay,
            paired_device_id: offer.paired_device_id,
            endpoint,
            key,
            token: offer.device_token,
        })
    }
}
