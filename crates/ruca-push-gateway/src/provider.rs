use crate::{
    db::{Job, Outcome},
    fcm_auth::FcmAuth,
    now,
};
use anyhow::{Context, Result, anyhow, ensure};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use reqwest::{Client, RequestBuilder};
use ring::{
    digest,
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair},
};
use ruca_push_contract::{
    PushNotificationKind,
    limits::{ANDROID_CHANNEL_ID, APNS_TOPIC},
};
use serde_json::{Value, json};
use std::{sync::Mutex, time::Duration};

pub struct Providers {
    client: Client,
    pub(crate) fcm_base: String,
    pub(crate) apns_prod: String,
    pub(crate) apns_sandbox: String,
    project: Option<String>,
    fcm_auth: Option<FcmAuth>,
    apple: Option<Apple>,
    topic: String,
}
struct Apple {
    key: EcdsaKeyPair,
    kid: String,
    team: String,
    cache: Mutex<Option<(u64, String)>>,
}

impl Apple {
    fn token(&self) -> Result<String> {
        let stamp = now() / 1000;
        let mut cached = self.cache.lock().unwrap();
        if let Some((issued, token)) = &*cached
            && stamp >= *issued
            && stamp - *issued < 50 * 60
        {
            return Ok(token.clone());
        }
        let header =
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&json!({"alg":"ES256","kid":self.kid}))?);
        let payload =
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&json!({"iss":self.team,"iat":stamp}))?);
        let input = format!("{header}.{payload}");
        let sig = self
            .key
            .sign(&SystemRandom::new(), input.as_bytes())
            .map_err(|_| anyhow!("APNs signer failed"))?;
        let token = format!("{input}.{}", URL_SAFE_NO_PAD.encode(sig.as_ref()));
        *cached = Some((stamp, token.clone()));
        Ok(token)
    }
}

fn setting(key: &str) -> Option<String> {
    ruca_env::var(key).ok().filter(|s| !s.trim().is_empty())
}
impl Providers {
    pub fn read() -> Result<Self> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()?;
        let apple = match (
            setting("RUCA_PUSH_APNS_KEY"),
            setting("RUCA_PUSH_APNS_KEY_ID"),
            setting("RUCA_PUSH_APPLE_TEAM_ID"),
        ) {
            (None, None, None) => None,
            (Some(pem), Some(kid), Some(team)) => {
                ensure!(
                    [&kid, &team].iter().all(|s| s.len() == 10
                        && s.bytes()
                            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())),
                    "Invalid Apple credential identifier"
                );
                let encoded = pem
                    .trim()
                    .strip_prefix("-----BEGIN PRIVATE KEY-----")
                    .and_then(|p| p.strip_suffix("-----END PRIVATE KEY-----"))
                    .context("Expected a PEM PKCS#8 APNs signing key")?;
                let der = zeroize::Zeroizing::new(
                    STANDARD.decode(encoded.split_whitespace().collect::<String>())?,
                );
                let key = EcdsaKeyPair::from_pkcs8(
                    &ECDSA_P256_SHA256_FIXED_SIGNING,
                    &der,
                    &SystemRandom::new(),
                )
                .map_err(|_| anyhow!("Invalid APNs signing key"))?;
                Some(Apple {
                    key,
                    kid,
                    team,
                    cache: Mutex::default(),
                })
            }
            _ => anyhow::bail!("Supply the APNs key, key ID and Apple team ID together"),
        };
        let project = setting("RUCA_PUSH_FCM_PROJECT_ID");
        if let Some(id) = &project {
            ensure!(
                (4..=64).contains(&id.len())
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
                "Invalid FCM project ID"
            );
        }
        Ok(Self {
            client,
            fcm_base: "https://fcm.googleapis.com".into(),
            apns_prod: "https://api.push.apple.com".into(),
            apns_sandbox: "https://api.sandbox.push.apple.com".into(),
            fcm_auth: project.as_ref().map(|_| FcmAuth::read()).transpose()?,
            project,
            apple,
            topic: setting("RUCA_PUSH_APNS_TOPIC").unwrap_or_else(|| APNS_TOPIC.into()),
        })
    }

    async fn request(&self, job: &Job) -> Result<RequestBuilder> {
        let n = &job.notification;
        let identity = n
            .notification_id
            .as_ref()
            .map(|id| json!(id))
            .unwrap_or_else(|| json!([n.notification_epoch, n.notification_seq]));
        let collapse = hex::encode(
            digest::digest(
                &digest::SHA256,
                &serde_json::to_vec(&json!([job.host, identity]))?,
            )
            .as_ref(),
        );
        let mut orca = serde_json::to_value(n)?;
        let fields = orca.as_object_mut().unwrap();
        for key in ["sound", "expiresAt", "badge", "title", "body"] {
            fields.remove(key);
        }
        fields.insert("hostFingerprint".into(), json!(job.host));
        let dismiss = n.kind == Some(PushNotificationKind::Dismiss);
        let badge = n.kind == Some(PushNotificationKind::Badge);
        if job.platform == "ios" {
            let apple = self
                .apple
                .as_ref()
                .context("APNs credentials unavailable")?;
            let origin = if job.apns == "sandbox" {
                &self.apns_sandbox
            } else {
                &self.apns_prod
            };
            let mut req = self
                .client
                .post(format!("{origin}/3/device/{}", job.token))
                .bearer_auth(apple.token()?)
                .header("apns-topic", &self.topic)
                .header(
                    "apns-push-type",
                    if dismiss { "background" } else { "alert" },
                )
                .header("apns-priority", if dismiss { "5" } else { "10" })
                .header(
                    "apns-expiration",
                    if badge { 0 } else { job.expires / 1000 },
                );
            let body = if badge {
                json!({"aps":{"badge":job.badge.unwrap_or(0)}})
            } else if dismiss {
                json!({"aps":{"content-available":1},"orca":orca})
            } else {
                req = req.header("apns-collapse-id", &collapse);
                let mut aps = json!({"alert":{"title":n.title,"body":n.body},"thread-id":job.host});
                if n.sound != Some(false) {
                    aps["sound"] = "default".into();
                }
                if let Some(count) = job.badge {
                    aps["badge"] = count.into();
                }
                json!({"aps":aps,"orca":orca})
            };
            return Ok(req.json(&body));
        }
        let project = self.project.as_ref().context("FCM project unavailable")?;
        let token = self
            .fcm_auth
            .as_ref()
            .context("FCM credentials unavailable")?
            .token(&self.client)
            .await?;
        let mut data = serde_json::Map::new();
        for (key, value) in fields.iter().filter(|(_, v)| !v.is_null()) {
            let text = value
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| value.to_string());
            data.insert(key.clone(), Value::String(text));
        }
        if !dismiss {
            let channel = if n.sound == Some(false) {
                format!("{ANDROID_CHANNEL_ID}-silent")
            } else {
                ANDROID_CHANNEL_ID.into()
            };
            for (k, v) in [
                ("title", &n.title),
                ("message", &n.body),
                ("tag", &collapse),
                ("channelId", &channel),
            ] {
                data.insert(k.into(), json!(v));
            }
            if n.sound == Some(false) {
                data.insert("sound".into(), json!(""));
            }
        }
        let ttl = job.expires.saturating_sub(now()).div_ceil(1000);
        Ok(self.client.post(format!("{}/v1/projects/{project}/messages:send",self.fcm_base)).bearer_auth(token.trim())
            .json(&json!({"message":{"token":job.token,"android":{"priority":"HIGH","ttl":format!("{ttl}s")},"data":data}})))
    }

    pub async fn send(&self, job: &Job) -> Outcome {
        if job.expires <= now() {
            return Outcome::Error;
        }
        if job.platform == "android" && job.notification.kind == Some(PushNotificationKind::Badge) {
            return Outcome::Sent;
        }
        if (job.platform == "ios" && self.apple.is_none())
            || (job.platform == "android" && self.fcm_auth.is_none())
        {
            return Outcome::Error;
        }
        let Ok(req) = self.request(job).await else {
            return Outcome::Retry(10_000);
        };
        let Ok(mut res) = req.send().await else {
            return Outcome::Retry(10_000);
        };
        let status = res.status().as_u16();
        if (200..300).contains(&status) {
            return Outcome::Sent;
        }
        let delay = res
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0)
            .saturating_mul(1000);
        if status == 429 || status >= 500 {
            return Outcome::Retry(delay.max(if status == 429 { 60_000 } else { 10_000 }));
        }
        let mut bytes = Vec::new();
        while let Ok(Some(chunk)) = res.chunk().await {
            if bytes.len() + chunk.len() > 16384 {
                return Outcome::Error;
            }
            bytes.extend(chunk);
        }
        let error: Value = serde_json::from_slice(&bytes).unwrap_or_default();
        let dead = if job.platform == "ios" {
            status == 410
                || (status == 400
                    && matches!(
                        error["reason"].as_str(),
                        Some("BadDeviceToken" | "Unregistered")
                    ))
        } else {
            error["error"]["status"] == "UNREGISTERED"
                || error["error"]["details"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|d| d["errorCode"] == "UNREGISTERED"))
                || (error["error"]["status"] == "INVALID_ARGUMENT"
                    && error["error"]["message"].as_str().is_some_and(|msg| {
                        msg.split(|c: char| !c.is_alphanumeric() && c != '_')
                            .any(|w| w.eq_ignore_ascii_case("token"))
                    }))
        };
        if dead { Outcome::Dead } else { Outcome::Error }
    }

    #[cfg(test)]
    pub fn local(base: &str, token_file: std::path::PathBuf) -> Self {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng)
            .unwrap();
        Self {
            client: Client::builder()
                .timeout(Duration::from_secs(2))
                .build()
                .unwrap(),
            fcm_base: base.into(),
            apns_prod: base.into(),
            apns_sandbox: base.into(),
            project: Some("test-project".into()),
            fcm_auth: Some(FcmAuth::file(token_file)),
            apple: Some(Apple {
                key,
                kid: "TEST000000".into(),
                team: "MOCK000000".into(),
                cache: Mutex::default(),
            }),
            topic: APNS_TOPIC.into(),
        }
    }

    pub fn active(&self) -> bool {
        self.apple.is_some() || (self.project.is_some() && self.fcm_auth.is_some())
    }
}
