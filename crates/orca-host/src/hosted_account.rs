//! Headless OIDC device sign-in for a named public client and an explicit HTTPS issuer.
use crate::Devices;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use clap::Subcommand;
use orca_relay_edge::jwt::{Es256Keys, audience_matches};
use reqwest::{Client, Response, Url, header::CONTENT_TYPE};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::time::Instant;
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Subcommand)]
pub enum Command {
    /// Print a verification address and user code and wait for approval in any browser.
    Login {
        name: String,
        /// Exact issuer URL for a Keycloak-compatible realm with organizations and ES256 ID tokens.
        #[arg(long)]
        issuer: String,
        /// Public client registered with the issuer for the OAuth device grant.
        #[arg(long)]
        client_id: String,
        /// Trust only these PEM roots for this issuer (e.g. a private organization CA).
        #[arg(long)]
        ca_file: Option<PathBuf>,
    },
    /// List locally verified account sessions, selections and expiry times.
    Status,
    /// Stream the current local session and changes as JSON lines, including expiry.
    Watch {
        #[arg(long, value_parser=clap::value_parser!(u32).range(1..=86400))]
        timeout: Option<u32>,
    },
    /// Make an unexpired signed-in account active.
    Select { name: String },
    /// Select one organization ID from this account's signed membership.
    SelectOrg { name: String, org_id: String },
    /// Cancel pending local sign-in for this name.
    Cancel { name: String },
    /// Forget this account's local session and cancel its pending sign-in.
    Logout { name: String },
}
pub(super) struct Session {
    pub issuer: String,
    pub client: String,
    pub subject: String,
    pub organizations: BTreeMap<String, String>,
    pub expires: i64,
}
fn bounded(s: &str, n: usize) -> bool {
    !s.trim().is_empty() && s.trim() == s && s.len() <= n && !s.chars().any(char::is_control)
}
pub(super) async fn run(action: Command, mut db: Devices) -> Result<()> {
    match action {
        Command::Status => (),
        Command::Watch { timeout } => {
            let end = timeout.map(|seconds| Instant::now() + Duration::from_secs(seconds.into()));
            let mut last = None;
            loop {
                let snapshot = db.account_status()?;
                if last.as_ref() != Some(&snapshot) {
                    writeln!(std::io::stdout().lock(), "{}", snapshot)?;
                    std::io::stdout().flush()?;
                    last = Some(snapshot);
                }
                let now = Instant::now();
                if end.is_some_and(|deadline| now >= deadline) {
                    return Ok(());
                }
                let next = now + Duration::from_millis(400);
                tokio::time::sleep_until(end.map_or(next, |deadline| deadline.min(next))).await;
            }
        }
        Command::Login {
            name,
            issuer,
            client_id,
            ca_file,
        } => {
            ensure!(
                bounded(&name, 80) && bounded(&client_id, 256),
                "Invalid account name or client ID"
            );
            let flow = Uuid::new_v4().to_string();
            db.start_login(&name, &flow)?;
            let result = async {
                let provider = Provider::discover(&issuer, &client_id, ca_file.as_deref()).await?;
                ensure!(
                    db.current_login(&name, &flow)?,
                    "Sign-in was canceled or replaced"
                );
                provider.login(&name, &flow, &mut db).await
            }
            .await;
            db.cancel_login(&name, Some(&flow))?;
            result?;
        }
        Command::Select { name } => db.select_account(&name)?,
        Command::SelectOrg { name, org_id } => db.select_org(&name, &org_id)?,
        Command::Logout { name } => db.account_logout(&name)?,
        Command::Cancel { name } => db.cancel_login(&name, None)?,
    }
    println!("{}", serde_json::to_string_pretty(&db.account_status()?)?);
    Ok(())
}

fn secure_url(raw: &str) -> Result<Url> {
    ensure!(bounded(raw, 2048), "Invalid issuer endpoint");
    let url = Url::parse(raw).map_err(|_| anyhow::anyhow!("Invalid issuer endpoint"))?;
    ensure!(
        url.scheme() == "https"
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
            && url.query().is_none(),
        "Expected an HTTPS URL without user information, query or fragment"
    );
    Ok(url)
}
fn endpoint(issuer: &Url, raw: &str) -> Result<Url> {
    let candidate = secure_url(raw)?;
    ensure!(
        issuer.origin() == candidate.origin(),
        "Issuer advertised an endpoint on another origin"
    );
    Ok(candidate)
}
async fn read<T: DeserializeOwned>(mut r: Response) -> Result<T> {
    let mut body = Zeroizing::new(Vec::new());
    while let Some(bytes) = r
        .chunk()
        .await
        .map_err(|_| anyhow::anyhow!("Could not read issuer response"))?
    {
        ensure!(
            body.len() + bytes.len() <= 128 * 1024,
            "Issuer response was too large"
        );
        body.extend_from_slice(&bytes);
    }
    serde_json::from_slice(&body).map_err(|_| anyhow::anyhow!("Invalid issuer response"))
}
fn http(ca: Option<&Path>) -> Result<Client> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut builder = Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(15));
    if let Some(path) = ca {
        let mut pem = Vec::new();
        std::fs::File::open(path)?
            .take(128 * 1024 + 1)
            .read_to_end(&mut pem)?;
        ensure!(pem.len() <= 128 * 1024, "CA file too large");
        let certs =
            reqwest::Certificate::from_pem_bundle(&pem).context("Invalid issuer CA bundle")?;
        ensure!(!certs.is_empty(), "Empty issuer CA bundle");
        builder = builder.tls_certs_only(certs);
    }
    Ok(builder.build()?)
}
fn post(client: &Client, url: &Url, fields: &[(&str, &str)]) -> reqwest::RequestBuilder {
    let encoded = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields.iter().copied())
        .finish();
    client
        .post(url.clone())
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(encoded)
}
#[derive(Deserialize)]
struct Discovery {
    issuer: String,
    device_authorization_endpoint: String,
    token_endpoint: String,
    jwks_uri: String,
    id_token_signing_alg_values_supported: Vec<String>,
}
struct Provider {
    http: Client,
    issuer: String,
    client: String,
    device: Url,
    token: Url,
    keys: Url,
}
#[derive(Deserialize)]
struct DeviceGrant {
    device_code: String,
    user_code: String,
    verification_uri: String,
    expires_in: u64,
    interval: Option<u64>,
}
#[derive(Deserialize)]
struct Tokens {
    access_token: String,
    token_type: String,
    id_token: String,
}
#[derive(Deserialize)]
struct Claims {
    iss: String,
    sub: String,
    aud: Value,
    iat: i64,
    exp: i64,
    azp: Option<String>,
    nbf: Option<i64>,
    at_hash: Option<String>,
    #[serde(default)]
    organization: BTreeMap<String, Org>,
}
#[derive(Deserialize)]
struct Org {
    id: String,
}
const GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
impl Provider {
    async fn discover(issuer: &str, client: &str, ca: Option<&Path>) -> Result<Self> {
        let origin = secure_url(issuer)?;
        let http = http(ca)?;
        let url = format!(
            "{}/.well-known/openid-configuration",
            issuer.trim_end_matches('/')
        );
        let res = http
            .get(&url)
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("Could not contact OIDC issuer"))?;
        ensure!(res.status().is_success(), "OIDC discovery failed");
        let doc: Discovery = read(res).await?;
        ensure!(
            doc.issuer == issuer
                && doc
                    .id_token_signing_alg_values_supported
                    .iter()
                    .any(|a| a == "ES256"),
            "Issuer or supported ID token signature did not match"
        );
        Ok(Self {
            http,
            issuer: issuer.to_owned(),
            client: client.to_owned(),
            device: endpoint(&origin, &doc.device_authorization_endpoint)?,
            token: endpoint(&origin, &doc.token_endpoint)?,
            keys: endpoint(&origin, &doc.jwks_uri)?,
        })
    }
    async fn login(&self, name: &str, flow: &str, db: &mut Devices) -> Result<()> {
        let res = post(
            &self.http,
            &self.device,
            &[
                ("client_id", &self.client),
                ("scope", "openid organization:*"),
            ],
        )
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("Could not initiate device sign-in"))?;
        ensure!(
            res.status().is_success(),
            "Issuer rejected the device authorization request"
        );
        let grant: DeviceGrant = read(res).await?;
        let device_code = Zeroizing::new(grant.device_code);
        let check = endpoint(&self.device, &grant.verification_uri)?;
        ensure!(
            bounded(&device_code, 4096) && bounded(&grant.user_code, 128) && grant.expires_in > 0,
            "Issuer returned an invalid device grant"
        );
        let mut seconds = grant.interval.unwrap_or(5);
        ensure!(seconds > 0, "Issuer supplied an invalid polling interval");
        ensure!(
            db.current_login(name, flow)?,
            "Sign-in was canceled or replaced"
        );
        let deadline = Instant::now() + Duration::from_secs(grant.expires_in.min(1800));
        writeln!(
            std::io::stderr().lock(),
            "{}",
            json!({"verificationUri":check.as_str(),"userCode":grant.user_code})
        )?;
        let tokens = tokio::time::timeout_at(deadline, async {
            loop {
                tokio::time::sleep(Duration::from_secs(seconds.min(1800))).await;
                ensure!(
                    db.current_login(name, flow)?,
                    "Sign-in was canceled or replaced"
                );
                let reply = post(
                    &self.http,
                    &self.token,
                    &[
                        ("grant_type", GRANT),
                        ("client_id", &self.client),
                        ("device_code", &device_code),
                    ],
                )
                .send()
                .await;
                let response = match reply {
                    Ok(r) => r,
                    Err(e) if e.is_timeout() => {
                        seconds = seconds.saturating_mul(2);
                        continue;
                    }
                    Err(_) => bail!("Could not contact token endpoint"),
                };
                if response.status().is_success() {
                    return read::<Tokens>(response).await;
                }
                ensure!(
                    response.status() == reqwest::StatusCode::BAD_REQUEST,
                    "Issuer rejected the device grant"
                );
                #[derive(Deserialize)]
                struct Error {
                    error: String,
                }
                match read::<Error>(response).await?.error.as_str() {
                    "authorization_pending" => (),
                    "slow_down" => seconds = seconds.saturating_add(5),
                    "access_denied" => bail!("Device sign-in was denied"),
                    "expired_token" => bail!("Device sign-in expired"),
                    _ => bail!("Issuer rejected the device grant"),
                }
            }
        })
        .await
        .context("Device sign-in expired")??;
        let access = Zeroizing::new(tokens.access_token);
        let token = Zeroizing::new(tokens.id_token);
        ensure!(
            tokens.token_type.eq_ignore_ascii_case("bearer") && bounded(&access, 32768),
            "Invalid access-token response"
        );
        let keys = self
            .http
            .get(self.keys.clone())
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("Could not read issuer signing keys"))?;
        ensure!(
            keys.status().is_success(),
            "Issuer signing keys unavailable"
        );
        let keys: Value = read(keys).await?;
        let keys = Es256Keys::new(&keys.to_string())
            .map_err(|_| anyhow::anyhow!("Invalid issuer signing keys"))?;
        let claims: Claims = keys
            .verify(&token)
            .context("Invalid ID token signature or claims")?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)?
            .as_secs()
            .try_into()?;
        let session = self.session(claims, &access, now)?;
        db.finish_login(name, flow, &session)
    }
    fn session(&self, c: Claims, access: &str, now: i64) -> Result<Session> {
        ensure!(
            c.iss == self.issuer
                && bounded(&c.sub, 255)
                && audience_matches(&c.aud, &self.client)
                && c.azp.as_ref().is_none_or(|party| party == &self.client)
                && c.aud.as_array().is_none_or(|v| v.len() == 1),
            "ID token issuer, subject or audience did not match"
        );
        ensure!(
            c.exp > now
                && c.iat > 0
                && c.iat <= now.saturating_add(60)
                && c.iat < c.exp
                && c.nbf.is_none_or(|n| n <= now),
            "ID token is expired or not yet valid"
        );
        if let Some(hash) = c.at_hash {
            let digest = ring::digest::digest(&ring::digest::SHA256, access.as_bytes());
            ensure!(
                hash == URL_SAFE_NO_PAD.encode(&digest.as_ref()[..16]),
                "Access token did not match the ID token"
            );
        }
        ensure!(
            c.organization.len() <= 256,
            "Too many organization memberships"
        );
        let mut organizations = BTreeMap::new();
        let mut ids = BTreeSet::new();
        for (alias, org) in c.organization {
            ensure!(
                bounded(&alias, 256) && bounded(&org.id, 256) && ids.insert(org.id.clone()),
                "Invalid organization membership"
            );
            organizations.insert(alias, org.id);
        }
        Ok(Session {
            issuer: self.issuer.clone(),
            client: self.client.clone(),
            subject: c.sub,
            organizations,
            expires: c.exp,
        })
    }
}

#[cfg(test)]
mod hosted_accounts {
    use super::*;

    #[test]
    fn signed_claims_must_bind_issuer_client_time_memberships_and_access() -> Result<()> {
        let endpoint = Url::parse("https://issuer.example/realm")?;
        let p = Provider {
            http: http(None)?,
            issuer: endpoint.to_string(),
            client: "app".into(),
            device: endpoint.clone(),
            token: endpoint.clone(),
            keys: endpoint,
        };
        let digest = ring::digest::digest(&ring::digest::SHA256, b"mine");
        let base = json!({"iss":p.issuer,"sub":"me","aud":["app"],"azp":"app","exp":1100,"iat":999,"organization":{"one":{"id":"1"}},"at_hash":URL_SAFE_NO_PAD.encode(&digest.as_ref()[..16])});
        assert_eq!(
            p.session(serde_json::from_value(base.clone())?, "mine", 1000)?
                .subject,
            "me"
        );
        for (field, value) in [
            ("iss", json!("https://different.example")),
            ("aud", json!(["app", "untrusted"])),
            ("azp", json!("wrong")),
            ("exp", json!(1000)),
            ("iat", json!(1061)),
            ("nbf", json!(1001)),
            ("at_hash", json!("different")),
            (
                "organization",
                json!({"one":{"id":"1"},"another":{"id":"1"}}),
            ),
        ] {
            let mut altered = base.clone();
            altered[field] = value;
            assert!(
                p.session(serde_json::from_value(altered)?, "mine", 1000)
                    .is_err(),
                "{field}"
            );
        }
        assert!(secure_url("http://127.0.0.1:8080/realm").is_err());
        assert!(secure_url("https://user@issuer.example/realm").is_err());
        Ok(())
    }
}
