use anyhow::{Result, bail, ensure};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use libsodium_rs::{crypto_box, random};
use ring::{digest, hmac};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;
use zeroize::Zeroizing;

pub fn millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}
pub fn hash(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(digest::digest(&digest::SHA256, bytes))
}
pub fn token() -> String {
    let mut bytes = [0; 32];
    random::fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}
pub fn host_id(s: &str) -> bool {
    s.len() == 16
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}
pub fn token_shape(s: &str) -> bool {
    s.len() == 43
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}
pub fn opaque(s: &str) -> bool {
    !s.is_empty() && s.encode_utf16().count() <= 128
}
#[derive(Debug, Clone, Deserialize)]
pub struct Claims {
    pub sub: String,
    pub prof: String,
    #[serde(default)]
    pub org: String,
    #[serde(rename = "relayHostId")]
    pub host: String,
    pub exp: i64,
    pub purpose: String,
    pub iss: Option<String>,
    pub aud: Value,
    pub nbf: Option<i64>,
}
impl Claims {
    pub fn same(&self, b: &Self) -> bool {
        self.sub == b.sub && self.prof == b.prof && self.org == b.org && self.host == b.host
    }
}
pub struct Verifier {
    keys: crate::jwt::Es256Keys,
    issuer: Option<String>,
    audience: String,
}
impl Verifier {
    pub fn new(jwks: &str, issuer: Option<String>, audience: String) -> Result<Self> {
        ensure!(!audience.is_empty(), "empty JWT audience");
        Ok(Self {
            keys: crate::jwt::Es256Keys::new(jwks)?,
            issuer,
            audience,
        })
    }
    pub fn verify(&self, bearer: &str) -> Option<Claims> {
        let c: Claims = self.keys.verify(bearer)?;
        let now = millis() / 1000;
        let aud = crate::jwt::audience_matches(&c.aud, &self.audience);
        (aud && self
            .issuer
            .as_ref()
            .is_none_or(|v| c.iss.as_ref() == Some(v))
            && c.exp > now
            && c.nbf.is_none_or(|t| t <= now)
            && !c.sub.is_empty()
            && !c.prof.is_empty()
            && host_id(&c.host)
            && c.purpose == "host-control")
            .then_some(c)
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Hello {
    #[serde(rename = "type")]
    pub kind: String,
    pub v: u8,
    pub relay_host_id: String,
    pub assignment_epoch: i64,
    pub host_public_key_b64: String,
    pub app_version: String,
    pub previous_generation: Option<i64>,
    pub control_resume_secret: Option<String>,
}
pub struct Transcript<'a> {
    pub origin: &'a str,
    pub ephemeral: &'a [u8],
    pub nonce: &'a [u8],
    pub id: &'a str,
    pub issued: i64,
    pub expires: i64,
    pub claims: &'a Claims,
    pub host_key: &'a [u8],
    pub epoch: i64,
    pub previous: Option<i64>,
    pub resume: bool,
}
impl Transcript<'_> {
    pub fn bytes(&self) -> Vec<u8> {
        let mut buf = Vec::new();
        let mut field = |name: &str, data: &[u8]| {
            for part in [name.as_bytes(), data] {
                buf.extend((part.len() as u32).to_be_bytes());
                buf.extend(part)
            }
        };
        field("protocol", b"orca-relay-host-proof/v1");
        field("version", &[1]);
        field("relayOrigin", self.origin.as_bytes());
        field("relayEphemeralPublicKey", self.ephemeral);
        field("challengeNonce", self.nonce);
        field("challengeId", self.id.as_bytes());
        field("issuedAt", &self.issued.to_be_bytes());
        field("expiresAt", &self.expires.to_be_bytes());
        field("userId", self.claims.sub.as_bytes());
        field("profileId", self.claims.prof.as_bytes());
        field("organizationId", self.claims.org.as_bytes());
        field("relayHostId", self.claims.host.as_bytes());
        field("hostPublicKey", self.host_key);
        field("assignmentEpoch", &self.epoch.to_be_bytes());
        field(
            "previousGeneration",
            self.previous
                .map(i64::to_be_bytes)
                .as_ref()
                .map_or(&[], |v| v.as_slice()),
        );
        field("resumeRequested", &[self.resume as u8]);
        buf
    }
}
pub fn challenge(
    origin: &str,
    claims: &Claims,
    h: &Hello,
    rebind: bool,
) -> Result<(Value, Vec<u8>)> {
    ensure!(
        h.kind == "host-hello"
            && h.v == 1
            && opaque(&h.app_version)
            && h.relay_host_id == claims.host
            && h.previous_generation
                .is_none_or(|g| (0..=9007199254740991).contains(&g))
            && h.control_resume_secret.as_deref().is_none_or(token_shape),
        "invalid hello"
    );
    let key = STANDARD.decode(&h.host_public_key_b64)?;
    if key.len() != 32 || hash(&key)[..16] != claims.host {
        bail!("host key mismatch")
    }
    let id = Uuid::new_v4().to_string();
    let issued = millis();
    let expires = issued + 10000;
    let eph = crypto_box::KeyPair::generate();
    let nonce = crypto_box::Nonce::generate();
    let transcript = Transcript {
        origin,
        ephemeral: eph.public_key.as_bytes(),
        nonce: nonce.as_bytes(),
        id: &id,
        issued,
        expires,
        claims,
        host_key: &key,
        epoch: h.assignment_epoch,
        previous: h.previous_generation,
        resume: rebind,
    }
    .bytes();
    let mut secret = Zeroizing::new([0u8; 32]);
    random::fill_bytes(&mut *secret);
    let mut plain = Zeroizing::new(b"orca-relay-host-challenge/v1\0".to_vec());
    plain.extend((transcript.len() as u32).to_be_bytes());
    plain.extend(&transcript);
    plain.extend(*secret);
    let cipher = crypto_box::seal(
        &plain,
        &nonce,
        &crypto_box::PublicKey::from_bytes(&key)?,
        &eph.secret_key,
    )?;
    let mut mac = hmac::Context::with_key(&hmac::Key::new(hmac::HMAC_SHA256, &*secret));
    mac.update(b"orca-relay-host-proof/v1\0ack\0");
    mac.update(&transcript);
    Ok((
        json!({"type":"host-challenge","challengeId":id,"relayEphemeralPublicKeyB64":STANDARD.encode(eph.public_key.as_bytes()),"nonceB64":STANDARD.encode(nonce.as_bytes()),"ciphertextB64":STANDARD.encode(cipher),"expiresAt":expires}),
        mac.sign().as_ref().to_vec(),
    ))
}

/// Signed front-door claims use the original spelling of the IP and timestamp in the MAC.
pub fn ingress<'a>(
    header: &'a str,
    keys: &[hmac::Key],
    now: i64,
) -> Option<(&'a str, std::net::IpAddr)> {
    let (signed, mac) = header.rsplit_once(' ')?;
    let mut fields = signed.split(' ');
    let (version, name, origin, ip, seconds) = (
        fields.next()?,
        fields.next()?,
        fields.next()?,
        fields.next()?,
        fields.next()?,
    );
    if fields.next().is_some()
        || version != "v1"
        || name.is_empty()
        || name.len() > 32
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        || seconds.is_empty()
        || seconds.len() > 12
        || !seconds.bytes().all(|b| b.is_ascii_digit())
        || !token_shape(mac)
    {
        return None;
    }
    let timestamp = seconds.parse::<i64>().ok()? * 1000;
    if (now - timestamp).abs() > 120_000 {
        return None;
    }
    let signature = URL_SAFE_NO_PAD.decode(mac).ok()?;
    if !keys
        .iter()
        .any(|key| hmac::verify(key, signed.as_bytes(), &signature).is_ok())
    {
        return None;
    }
    let url = url::Url::parse(origin).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.origin().ascii_serialization() != origin {
        return None;
    }
    Some((origin, ip.parse().ok()?))
}
