use anyhow::{Result, anyhow, ensure};
use base64::{
    Engine, alphabet,
    engine::{
        GeneralPurpose,
        general_purpose::{NO_PAD, STANDARD, URL_SAFE_NO_PAD},
    },
};
use serde::Deserialize;
use std::io::Read;
use url::{Host, Url};

pub struct Offer {
    pub(crate) endpoint: Url,
    pub(crate) key: [u8; 32],
    pub(crate) relay: Option<crate::relay::RelayOffer>,
    pub(crate) paired_device_id: Option<String>,
    pub(crate) token: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireOffer {
    v: u8,
    endpoint: String,
    public_key_b64: String,
    device_token: String,
    #[serde(default, deserialize_with = "present")]
    scope: Option<String>,
    #[serde(default, deserialize_with = "present")]
    relay: Option<crate::relay::RelayOffer>,
    #[serde(default, deserialize_with = "present")]
    paired_device_id: Option<String>,
}

fn present<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    value: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(value).map(Some)
}

impl Offer {
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    pub fn read_file(path: &std::path::Path) -> Result<Self> {
        let mut options = std::fs::File::options();
        options.read(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
        let file = options.open(path)?;
        ensure!(
            file.metadata()?.is_file(),
            "Expected a regular access-link file"
        );
        Self::read(file)
    }
    pub fn pinned_host_key(&self) -> String {
        STANDARD.encode(self.key)
    }

    pub fn read(input: impl Read) -> Result<Self> {
        Self::read_for(input, "runtime")
    }

    pub(crate) fn as_mobile_code(&self, token: &str) -> String {
        let mut v = serde_json::json!({"v":2,"scope":"mobile","endpoint":self.endpoint.as_str(),"publicKeyB64":STANDARD.encode(self.key),"deviceToken":token});
        if let Some(id) = &self.paired_device_id {
            v["pairedDeviceId"] = serde_json::json!(id)
        }
        if let Some(relay) = &self.relay {
            v["relay"] = serde_json::json!(relay)
        }
        URL_SAFE_NO_PAD.encode(v.to_string())
    }

    pub(crate) fn read_for(input: impl Read, scope: &str) -> Result<Self> {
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
            .is_some_and(|s| s.eq_ignore_ascii_case("orca://"))
        {
            let link = Url::parse(text)?;
            ensure!(
                link.host_str() == Some("pair")
                    && matches!(link.path(), "" | "/")
                    && link.username().is_empty()
                    && link.password().is_none()
                    && link.port().is_none(),
                "Invalid Orca pairing link"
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
        let offer: WireOffer =
            serde_json::from_slice(&wire).map_err(|_| anyhow!("Invalid Orca pairing offer"))?;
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
        if let Some(relay) = &offer.relay {
            ensure!(
                STANDARD.encode(key) == offer.public_key_b64,
                "Noncanonical relay host key"
            );
            relay.validate(&key)?;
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
