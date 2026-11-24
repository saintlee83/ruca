//! Signature verification shared by the relay and connector wake service.
//! Each service validates the claims for its own audience and purpose.
use anyhow::{Result, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::signature;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;

#[derive(Deserialize)]
struct Jose {
    alg: String,
    kid: Option<String>,
    crit: Option<Value>,
    b64: Option<bool>,
}
#[derive(Deserialize)]
struct Jwk {
    kty: String,
    crv: Option<String>,
    x: Option<String>,
    y: Option<String>,
    kid: Option<String>,
    alg: Option<String>,
    #[serde(rename = "use")]
    usage: Option<String>,
    key_ops: Option<Vec<String>>,
}
pub struct Es256Keys(Vec<(Option<String>, Vec<u8>)>);
impl Es256Keys {
    pub fn new(jwks: &str) -> Result<Self> {
        #[derive(Deserialize)]
        struct Jwks {
            keys: Vec<Jwk>,
        }
        let mut keys = Vec::new();
        for k in serde_json::from_str::<Jwks>(jwks)?.keys {
            if k.kty != "EC"
                || k.crv.as_deref() != Some("P-256")
                || k.alg.as_deref().is_some_and(|x| x != "ES256")
                || k.usage.as_deref().is_some_and(|x| x != "sig")
                || k.key_ops
                    .as_ref()
                    .is_some_and(|ops| !ops.iter().any(|o| o == "verify"))
            {
                continue;
            }
            let mut point = vec![4];
            for ordinate in [k.x, k.y] {
                let raw = URL_SAFE_NO_PAD.decode(ordinate.unwrap_or_default())?;
                ensure!(raw.len() == 32, "invalid JWKS point");
                point.extend(raw)
            }
            keys.push((k.kid, point));
        }
        ensure!(!keys.is_empty(), "JWKS has no ES256 verification key");
        Ok(Self(keys))
    }
    pub fn verify<T: DeserializeOwned>(&self, bearer: &str) -> Option<T> {
        if bearer.len() > 8192 {
            return None;
        }
        let mut parts = bearer.split('.');
        let (head, body, sig) = (parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some() {
            return None;
        }
        let header: Jose = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(head).ok()?).ok()?;
        if header.alg != "ES256" || header.crit.is_some() || header.b64 == Some(false) {
            return None;
        }
        let signature = URL_SAFE_NO_PAD.decode(sig).ok()?;
        let signed = &bearer.as_bytes()[..head.len() + 1 + body.len()];
        if !self.0.iter().any(|(id, k)| {
            header.kid.as_ref().is_none_or(|v| Some(v) == id.as_ref())
                && signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_FIXED, k)
                    .verify(signed, &signature)
                    .is_ok()
        }) {
            return None;
        }
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(body).ok()?).ok()
    }
}
/// Accept either spelling of the registered JWT audience claim.
pub fn audience_matches(aud: &Value, expected: &str) -> bool {
    aud.as_str() == Some(expected)
        || aud.as_array().is_some_and(|a| {
            a.iter().all(Value::is_string) && a.iter().any(|v| v.as_str() == Some(expected))
        })
}
