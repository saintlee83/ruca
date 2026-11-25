//! Orca push gateway v1 JSON messages and host-proof byte encodings.
//!
//! Deserialize a message with `serde_json::from_slice` to validate its wire shape.
//! Apply [`limits::MAX_HTTP_BODY_BYTES`] when reading an HTTP request. Text limits
//! count UTF-16 units, and Rust strings require valid Unicode scalar values.
pub mod limits;
pub mod proof;
pub mod scalars;

use limits::*;
pub use proof::*;
pub use scalars::*;
use serde::{Deserialize, Deserializer, Serialize, de::Error};
use serde_json::{Map, Value};

// Serde normally accepts positional arrays for structs. The gateway requires strict JSON objects.
macro_rules! message {
    ($name:ident { $($(#[$attr:meta])* $field:ident: $ty:ty),* $(,)? } $( => $check:ident )?) => {
        #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
        #[serde(rename_all = "camelCase")]
        pub struct $name {
            $($(#[$attr])* pub $field: $ty),*
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase", deny_unknown_fields)]
                struct Fields { $($(#[$attr])* $field: $ty),* }
                let object = Map::<String, Value>::deserialize(deserializer)?;
                let fields: Fields = serde_json::from_value(Value::Object(object))
                    .map_err(D::Error::custom)?;
                let msg = Self { $($field: fields.$field),* };
                $( $check(&msg).map_err(D::Error::custom)?; )?
                Ok(msg)
            }
        }
    }
}

fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

macro_rules! wire_enum {
    ($name:ident { $($variant:ident => $text:literal),+ }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
        pub enum $name { $(#[serde(rename = $text)] $variant),+ }
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                match String::deserialize(deserializer)?.as_str() {
                    $( $text => Ok(Self::$variant), )+
                    _ => Err(D::Error::custom(concat!("Invalid ", stringify!($name)))),
                }
            }
        }
    }
}

wire_enum!(PushPlatform { Ios => "ios", Android => "android" });
wire_enum!(ApnsEnvironment { Sandbox => "sandbox", Production => "production" });
wire_enum!(PushNotificationSource { AgentTaskComplete => "agent-task-complete", TerminalBell => "terminal-bell", Plugin => "plugin" });
wire_enum!(PushAgentState { NeedsInput => "needs-input", Finished => "finished" });
wire_enum!(PushNotificationKind { Alert => "alert", Dismiss => "dismiss", Badge => "badge" });
wire_enum!(PushSendStatus { Queued => "queued", Dead => "dead", RateLimited => "rate_limited", Error => "error" });

message!(PushHostChallengeRequest {
    v: Version,
    host_public_key_b64: Base6432Byte
});
message!(PushHostChallengeResponse {
    challenge_id: OpaqueId,
    gateway_ephemeral_public_key_b64: Base6432Byte,
    nonce_b64: Base64Raw24Byte,
    ciphertext_b64: BoundedCiphertext,
    expires_at: EpochMs,
});
message!(PushHostSessionRequest {
    v: Version,
    challenge_id: OpaqueId,
    proof_b64: Base6432Byte
});
message!(PushHostSessionResponse {
    session_token: Base64Url32Byte,
    expires_at: EpochMs,
    host_fingerprint: PushHostFingerprint
});

message!(PushDeviceRegistrationRequest {
    v: Version,
    device_id: OpaqueId,
    platform: PushPlatform,
    token: String,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    apns_environment: Option<ApnsEnvironment>,
} => check_device);

fn check_device(device: &PushDeviceRegistrationRequest) -> Result<(), &'static str> {
    if !text_len(&device.token, 1, 4096) {
        return Err("Invalid push token length");
    }
    match device.platform {
        PushPlatform::Ios => {
            if device.apns_environment.is_none()
                || !device.token.len().is_multiple_of(2)
                || !device.token.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err("iOS requires apnsEnvironment and a hex-encoded token");
            }
        }
        PushPlatform::Android => {
            if device.apns_environment.is_some()
                || device.token.len() < 32
                || !device
                    .token
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'.' | b'-'))
            {
                return Err("Android requires an FCM token and omits apnsEnvironment");
            }
        }
    }
    Ok(())
}

message!(PushDeviceSummary {
    registration_id: OpaqueId,
    device_id: OpaqueId,
    platform: PushPlatform,
    dead: bool
});

message!(PushNotification {
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    notification_id: Option<String>,
    notification_seq: Sequence,
    notification_epoch: OpaqueId,
    source: PushNotificationSource,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    sound: Option<bool>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    kind: Option<PushNotificationKind>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    badge: Option<WireInteger<0, MAX_BADGE_COUNT>>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    expires_at: Option<WireInteger<1, MAX_SAFE_INTEGER>>,
    #[serde(deserialize_with = "Option::deserialize")]
    agent_state: Option<PushAgentState>,
    title: String,
    body: String,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    worktree_id: Option<String>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pane_key: Option<String>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    execution_host: Option<String>,
} => check_notification);

fn check_notification(notification: &PushNotification) -> Result<(), &'static str> {
    if notification.notification_id.as_ref().is_some_and(|id| {
        id.is_empty() || id.len() > 2048 || !id.bytes().all(|b| (0x20..=0x7e).contains(&b))
    }) {
        return Err("Invalid notificationId");
    }
    if notification.kind == Some(PushNotificationKind::Dismiss)
        && notification.notification_id.is_none()
    {
        return Err("dismiss requires notificationId");
    }
    if (notification.kind == Some(PushNotificationKind::Badge)) != notification.badge.is_some() {
        return Err("badge is sent with the badge kind only");
    }
    if !text_len(&notification.title, 1, TITLE_MAX_CHARS)
        || !text_len(&notification.body, 0, BODY_MAX_CHARS)
    {
        return Err("Invalid notification title or body length");
    }
    if [&notification.worktree_id, &notification.pane_key]
        .into_iter()
        .flatten()
        .any(|s| !text_len(s, 1, 2048))
    {
        return Err("Invalid worktreeId or paneKey");
    }
    if let Some(host) = &notification.execution_host {
        let valid = host.strip_prefix("runtime:").is_some_and(|id| {
            !id.is_empty()
                && !id
                    .chars()
                    .any(|c| c == '|' || c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}'))
        });
        if !valid || !text_len(host, 1, 2048) {
            return Err("Invalid executionHost");
        }
    }
    if serde_json::to_vec(notification)
        .map_err(|_| "Cannot encode notification")?
        .len()
        > 3000
    {
        return Err("Notification exceeds provider payload budget");
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<OpaqueId>")]
pub struct RegistrationIds(Vec<OpaqueId>);

impl TryFrom<Vec<OpaqueId>> for RegistrationIds {
    type Error = &'static str;
    fn try_from(ids: Vec<OpaqueId>) -> Result<Self, Self::Error> {
        if !(1..=MAX_REGISTRATION_IDS_PER_SEND).contains(&ids.len()) {
            return Err("Invalid registrationIds length");
        }
        let mut unique = Vec::new();
        for id in ids {
            if !unique.contains(&id) {
                unique.push(id);
            }
        }
        Ok(Self(unique))
    }
}

impl RegistrationIds {
    pub fn as_slice(&self) -> &[OpaqueId] {
        &self.0
    }
}

message!(PushSendRequest {
    v: Version,
    registration_ids: RegistrationIds,
    notification: PushNotification
});
message!(PushSendResult {
    registration_id: OpaqueId,
    status: PushSendStatus
});
