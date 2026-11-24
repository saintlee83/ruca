use crate::now;
use anyhow::{Result, anyhow, bail, ensure};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use reqwest::Client;
use ring::{
    rand::SystemRandom,
    signature::{RSA_PKCS1_SHA256, RsaKeyPair},
};
use serde::Deserialize;
use serde_json::json;
use std::{env, fs, path::PathBuf, sync::Mutex};
use zeroize::Zeroizing;

const SCOPE: &str = "https://www.googleapis.com/auth/firebase.messaging";
const OAUTH: &str = "https://oauth2.googleapis.com/token";
const METADATA: &str =
    "http://metadata.google.internal/computeMetadata/v1/instance/service-accounts/default/token";

enum Source {
    File(PathBuf),
    Account { email: String, key: Box<RsaKeyPair> },
    Metadata,
}
pub struct FcmAuth {
    source: Source,
    cached: Mutex<Option<(u64, String)>>,
}

#[derive(Deserialize)]
struct Account {
    #[serde(rename = "type")]
    kind: String,
    client_email: String,
    private_key: String,
    token_uri: String,
}

impl FcmAuth {
    pub fn file(path: PathBuf) -> Self {
        Self {
            source: Source::File(path),
            cached: Mutex::default(),
        }
    }

    pub fn read() -> Result<Self> {
        if let Some(path) = ruca_env::var_os("RUCA_PUSH_FCM_ACCESS_TOKEN_FILE") {
            return Ok(Self::file(path.into()));
        }
        let source = if let Some(path) = env::var_os("GOOGLE_APPLICATION_CREDENTIALS") {
            let account: Account = serde_json::from_reader(fs::File::open(path)?)?;
            ensure!(
                account.kind == "service_account"
                    && account.token_uri == OAUTH
                    && !account.client_email.is_empty(),
                "Expected Google service account credentials"
            );
            let pem = account
                .private_key
                .trim()
                .strip_prefix("-----BEGIN PRIVATE KEY-----")
                .and_then(|k| k.strip_suffix("-----END PRIVATE KEY-----"))
                .ok_or_else(|| anyhow!("Expected PKCS#8 RSA key"))?;
            let bytes =
                Zeroizing::new(STANDARD.decode(pem.split_whitespace().collect::<String>())?);
            let key = RsaKeyPair::from_pkcs8(&bytes)
                .map_err(|_| anyhow!("Invalid service account RSA key"))?;
            Source::Account {
                email: account.client_email,
                key: Box::new(key),
            }
        } else {
            Source::Metadata
        };
        Ok(Self {
            source,
            cached: Mutex::default(),
        })
    }

    pub async fn token(&self, client: &Client) -> Result<String> {
        if let Source::File(path) = &self.source {
            let token = fs::read_to_string(path)?.trim().to_owned();
            ensure!(!token.is_empty(), "Empty FCM OAuth token");
            return Ok(token);
        }
        let stamp = now() / 1000;
        if let Some((expires, token)) = &*self.cached.lock().unwrap()
            && stamp + 60 < *expires
        {
            return Ok(token.clone());
        }
        let mut response = match &self.source {
            Source::File(_) => unreachable!(),
            Source::Metadata => {
                let response = client
                    .get(METADATA)
                    .header("Metadata-Flavor", "Google")
                    .send()
                    .await?
                    .error_for_status()?;
                ensure!(
                    response
                        .headers()
                        .get("Metadata-Flavor")
                        .and_then(|s| s.to_str().ok())
                        == Some("Google"),
                    "Invalid metadata response"
                );
                response
            }
            Source::Account { email, key } => {
                let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","typ":"JWT"}"#);
                let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(
                    &json!({"iss":email,"scope":SCOPE,"aud":OAUTH,"iat":stamp,"exp":stamp+3600}),
                )?);
                let signing_input = format!("{header}.{payload}");
                let mut signature = vec![0; key.public().modulus_len()];
                key.sign(
                    &RSA_PKCS1_SHA256,
                    &SystemRandom::new(),
                    signing_input.as_bytes(),
                    &mut signature,
                )
                .map_err(|_| anyhow!("Google OAuth signer failed"))?;
                let assertion = format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(signature));
                let body = url::form_urlencoded::Serializer::new(String::new())
                    .append_pair("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer")
                    .append_pair("assertion", &assertion)
                    .finish();
                client
                    .post(OAUTH)
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(body)
                    .send()
                    .await?
                    .error_for_status()?
            }
        };
        let mut data = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if data.len() + chunk.len() > 16 * 1024 {
                bail!("Oversized OAuth response")
            }
            data.extend(chunk);
        }
        #[derive(Deserialize)]
        struct Token {
            access_token: String,
            expires_in: u64,
        }
        let token: Token = serde_json::from_slice(&data)?;
        ensure!(
            !token.access_token.is_empty() && token.expires_in > 0,
            "Invalid OAuth token response"
        );
        *self.cached.lock().unwrap() = Some((
            stamp + token.expires_in.min(3600),
            token.access_token.clone(),
        ));
        Ok(token.access_token)
    }
}
