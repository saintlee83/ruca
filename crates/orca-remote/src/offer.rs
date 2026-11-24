use anyhow::Result;
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use orca_transport::offer::ParsedOffer;
use std::io::Read;
use url::Url;

#[derive(Clone)]
pub struct Offer {
    pub(crate) endpoint: Url,
    pub(crate) key: [u8; 32],
    pub(crate) relay: Option<crate::relay::RelayOffer>,
    pub(crate) paired_device_id: Option<String>,
    pub(crate) token: String,
}

impl Offer {
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    pub fn read_file(path: &std::path::Path) -> Result<Self> {
        let mut options = std::fs::File::options();
        options.read(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
        let file = options.open(path)?;
        anyhow::ensure!(
            file.metadata()?.is_file(),
            "Expected a regular access-link file"
        );
        Self::read(file)
    }
    /// Reopen a saved runtime link and verify the host identity pinned at registration.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    pub fn read_environment(env: &orca_workspace::Environment) -> Result<Self> {
        let offer = Self::read_file(&env.pairing_file)?;
        anyhow::ensure!(
            offer.pinned_host_key() == env.host_key,
            "Saved host key does not match the access link"
        );
        Ok(offer)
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
        let offer = ParsedOffer::<crate::relay::RelayOffer>::read_for(input, scope)?;
        if let Some(route) = &offer.relay {
            route.validate(&offer.key)?;
        }
        Ok(Self {
            endpoint: offer.endpoint,
            key: offer.key,
            token: offer.token,
            paired_device_id: offer.paired_device_id,
            relay: offer.relay,
        })
    }
}
