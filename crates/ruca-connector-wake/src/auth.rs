use anyhow::{Result, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::{digest, hmac};
use ruca_relay_edge::jwt::{Es256Keys, audience_matches};
use serde::Deserialize;
use serde_json::Value;

pub(super) fn hash(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(digest::digest(&digest::SHA256, bytes))
}
fn valid_mid(mid: &str) -> bool {
    (16..=64).contains(&mid.len())
        && mid
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}
pub(super) fn valid_host(value: &str) -> bool {
    let Some((sub, mid)) = value.rsplit_once(':') else {
        return false;
    };
    !sub.is_empty()
        && !sub.starts_with(':')
        && !sub.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
        && value.encode_utf16().count() <= 256
        && valid_mid(mid)
}
#[derive(Deserialize)]
struct WakeClaims {
    sub: String,
    mid: String,
    purpose: String,
    aud: Value,
    iss: Option<String>,
    exp: i64,
    nbf: Option<i64>,
}
#[derive(Deserialize)]
struct AdminClaims {
    aud: Value,
    iss: String,
    purpose: String,
    op: String,
    iat: i64,
    exp: Option<i64>,
    nbf: Option<i64>,
    #[serde(rename = "bodySha256")]
    body_hash: String,
}
#[derive(Deserialize)]
struct Header {
    alg: String,
    crit: Option<Value>,
    b64: Option<bool>,
}
pub(super) struct Auth {
    jwks: Es256Keys,
    issuer: Option<String>,
    admin_issuer: String,
    admin: Vec<hmac::Key>,
}
impl Auth {
    pub(super) fn new(
        jwks: &str,
        issuer: Option<String>,
        admin_issuer: String,
        keys: &[&str],
    ) -> Result<Self> {
        ensure!(
            !admin_issuer.is_empty()
                && !keys.is_empty()
                && keys.iter().all(|k| k.encode_utf16().count() >= 32),
            "expected the admin issuer and keys of at least 32 characters"
        );
        Ok(Self {
            jwks: Es256Keys::new(jwks)?,
            issuer,
            admin_issuer,
            admin: keys
                .iter()
                .map(|k| hmac::Key::new(hmac::HMAC_SHA256, k.as_bytes()))
                .collect(),
        })
    }
    pub(super) fn host(&self, bearer: &str, now: i64) -> Option<String> {
        let c: WakeClaims = self.jwks.verify(bearer)?;
        if !valid_mid(&c.mid)
            || !audience_matches(&c.aud, "orca-connector-wake")
            || c.purpose != "connector-wake"
            || c.exp <= now
            || c.nbf.is_some_and(|v| v > now)
            || self
                .issuer
                .as_ref()
                .is_some_and(|i| c.iss.as_ref() != Some(i))
        {
            return None;
        }
        let host = format!("{}:{}", c.sub, c.mid);
        valid_host(&host).then_some(host)
    }
    pub(super) fn admin(&self, token: &str, body: &[u8], now: i64) -> Option<(String, i64)> {
        if token.len() > 8192 {
            return None;
        }
        let (input, sig) = token.rsplit_once('.')?;
        let (header, payload) = input.split_once('.')?;
        let header: Header = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(header).ok()?).ok()?;
        if header.alg != "HS256" || header.crit.is_some() || header.b64 == Some(false) {
            return None;
        }
        let signature = URL_SAFE_NO_PAD.decode(sig).ok()?;
        if !self
            .admin
            .iter()
            .any(|key| hmac::verify(key, input.as_bytes(), &signature).is_ok())
        {
            return None;
        }
        let c: AdminClaims = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).ok()?).ok()?;
        let expires = c.iat.saturating_add(121).min(c.exp.unwrap_or(i64::MAX));
        (audience_matches(&c.aud, "orca-connector-wake-admin")
            && c.iss == self.admin_issuer
            && c.purpose == "connector-wake-admin"
            && c.op == "wake"
            && (now.saturating_sub(120)..=now).contains(&c.iat)
            && expires > now
            && c.nbf.is_none_or(|t| t <= now)
            && c.body_hash == hash(body))
        .then(|| (hash(input.as_bytes()), expires))
    }
}
