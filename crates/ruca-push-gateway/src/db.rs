use std::{
    fs::{self, File, OpenOptions},
    path::Path,
    sync::Mutex,
};

use anyhow::{Context, Result, ensure};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use libsodium_rs::{crypto_box, random, utils};
use ring::{digest, hmac};
use ruca_push_contract::{limits::*, *};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{Failure, now};

pub struct Store {
    connection: Mutex<Connection>,
    _lock: File,
}

pub struct Job {
    pub id: i64,
    pub registration: String,
    pub host: String,
    pub platform: String,
    pub token: String,
    pub apns: String,
    pub expires: u64,
    pub notification: PushNotification,
    pub badge: Option<u64>,
}

pub enum Outcome {
    Sent,
    Dead,
    Retry(u64),
    Error,
}

fn hash(b: &[u8]) -> Vec<u8> {
    digest::digest(&digest::SHA256, b).as_ref().to_vec()
}

impl Store {
    pub fn open(dir: &Path) -> Result<Self> {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(dir)?;
        let mut options = OpenOptions::new();
        options.create(true).read(true).write(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let lock = options.open(dir.join("gateway.lock"))?;
        lock.try_lock()
            .context("This gateway data directory is already in use")?;
        let file = dir.join("gateway.sqlite3");
        options.open(&file)?;
        let conn = Connection::open(file)?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        ensure!(version <= 1, "Unsupported gateway database version");
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL;
            BEGIN;
            CREATE TABLE IF NOT EXISTS challenges(id TEXT PRIMARY KEY,host TEXT NOT NULL,proof BLOB NOT NULL,expires INTEGER NOT NULL,consumed INTEGER NOT NULL DEFAULT 0);
            CREATE TABLE IF NOT EXISTS sessions(hash BLOB PRIMARY KEY,host TEXT NOT NULL UNIQUE,expires INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS devices(id TEXT PRIMARY KEY,host TEXT NOT NULL,device TEXT NOT NULL,platform TEXT NOT NULL,token TEXT NOT NULL,apns TEXT NOT NULL,dead INTEGER NOT NULL DEFAULT 0,updated INTEGER NOT NULL,badge INTEGER,badge_at INTEGER,UNIQUE(host,device));
            CREATE INDEX IF NOT EXISTS devices_token ON devices(token);
            CREATE TABLE IF NOT EXISTS events(id TEXT PRIMARY KEY,host TEXT NOT NULL,content TEXT NOT NULL,created INTEGER NOT NULL,expires INTEGER NOT NULL);
            CREATE INDEX IF NOT EXISTS events_quota ON events(host,created);
            CREATE TABLE IF NOT EXISTS recipients(event TEXT NOT NULL REFERENCES events(id) ON DELETE CASCADE,device TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,PRIMARY KEY(event,device));
            CREATE TABLE IF NOT EXISTS dismissed(host TEXT NOT NULL,epoch TEXT NOT NULL,name TEXT NOT NULL,seq INTEGER NOT NULL,created INTEGER NOT NULL,PRIMARY KEY(host,epoch,name));
            CREATE TABLE IF NOT EXISTS jobs(id INTEGER PRIMARY KEY,device TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,notification TEXT NOT NULL,due INTEGER NOT NULL,expires INTEGER NOT NULL);
            CREATE INDEX IF NOT EXISTS jobs_device ON jobs(device,id);
            PRAGMA user_version=1; COMMIT;")?;
        libsodium_rs::ensure_init()?;
        Ok(Self {
            connection: Mutex::new(conn),
            _lock: lock,
        })
    }

    pub fn ready(&self) -> bool {
        self.connection
            .lock()
            .unwrap()
            .query_row("SELECT 1", [], |r| r.get::<_, u8>(0))
            .is_ok()
    }

    pub fn challenge(&self, origin: &str, input: PushHostChallengeRequest) -> Result<Value> {
        let key: [u8; 32] = STANDARD
            .decode(input.host_public_key_b64.as_str())
            .ok()
            .and_then(|v| v.try_into().ok())
            .ok_or(Failure(400, "invalid_request"))?;
        let public = crypto_box::PublicKey::from_bytes(&key)?;
        let host = URL_SAFE_NO_PAD.encode(hash(&key))[..PUSH_HOST_FINGERPRINT_LENGTH].to_string();
        let eph = crypto_box::KeyPair::generate();
        let nonce = crypto_box::Nonce::generate();
        let mut secret = Zeroizing::new([0u8; 32]);
        random::fill_bytes(&mut *secret);
        let id = Uuid::new_v4().to_string();
        let issued = now();
        let expires = issued + CHALLENGE_TTL_MS;
        let transcript = build_push_host_proof_transcript(&PushHostProofTranscriptInput {
            gateway_origin: origin,
            gateway_ephemeral_public_key: eph.public_key.as_bytes(),
            challenge_nonce: nonce.as_bytes(),
            challenge_id: &id,
            issued_at: issued,
            expires_at: expires,
            host_fingerprint: &host,
            host_public_key: &key,
        })?;
        let plain = Zeroizing::new(build_push_host_challenge_plaintext(&transcript, &secret)?);
        let cipher = crypto_box::seal(&plain, &nonce, &public, &eph.secret_key)
            .map_err(|_| Failure(400, "invalid_request"))?;
        let proof = hmac::sign(
            &hmac::Key::new(hmac::HMAC_SHA256, &*secret),
            &build_push_host_proof_mac_input(&transcript),
        );
        self.connection.lock().unwrap().execute(
            "INSERT INTO challenges(id,host,proof,expires) VALUES(?,?,?,?)",
            params![id, host, hash(proof.as_ref()), expires],
        )?;
        Ok(
            json!({"challengeId":id,"gatewayEphemeralPublicKeyB64":STANDARD.encode(eph.public_key.as_bytes()),"nonceB64":STANDARD.encode(nonce.as_bytes()),"ciphertextB64":STANDARD.encode(cipher),"expiresAt":expires}),
        )
    }

    pub fn session(&self, input: PushHostSessionRequest) -> Result<Value> {
        let mut conn = self.connection.lock().unwrap();
        let tx = conn.transaction()?;
        let (host, stored, expires, consumed): (String, Vec<u8>, u64, bool) = tx
            .query_row(
                "SELECT host,proof,expires,consumed FROM challenges WHERE id=?",
                [input.challenge_id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?
            .ok_or(Failure(401, "invalid_challenge"))?;
        let proof = STANDARD
            .decode(input.proof_b64.as_str())
            .map_err(|_| Failure(401, "invalid_proof"))?;
        if consumed || now() > expires || !utils::memcmp(&stored, &hash(&proof)) {
            return Err(Failure(401, "invalid_proof").into());
        }
        tx.execute(
            "UPDATE challenges SET consumed=1 WHERE id=?",
            [input.challenge_id.as_str()],
        )?;
        let mut raw = Zeroizing::new([0; 32]);
        random::fill_bytes(&mut *raw);
        let token = URL_SAFE_NO_PAD.encode(*raw);
        let expires = now() + SESSION_TTL_MS;
        tx.execute(
            "INSERT OR REPLACE INTO sessions(hash,host,expires) VALUES(?,?,?)",
            params![hash(token.as_bytes()), host, expires],
        )?;
        tx.commit()?;
        Ok(json!({"sessionToken":token,"expiresAt":expires,"hostFingerprint":host}))
    }

    pub fn authenticate(&self, token: &str) -> Result<String> {
        let (host, expires): (String, u64) = self
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT host,expires FROM sessions WHERE hash=?",
                [hash(token.as_bytes())],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or(Failure(401, "invalid_token"))?;
        if now() > expires {
            return Err(Failure(401, "session_expired").into());
        }
        Ok(host)
    }

    pub fn register(&self, host: &str, device: PushDeviceRegistrationRequest) -> Result<Value> {
        let mut conn = self.connection.lock().unwrap();
        let tx = conn.transaction()?;
        let id: Option<String> = tx
            .query_row(
                "SELECT id FROM devices WHERE host=? AND device=?",
                params![host, device.device_id.as_str()],
                |r| r.get(0),
            )
            .optional()?;
        if id.is_none()
            && tx.query_row("SELECT count(*) FROM devices WHERE host=?", [host], |r| {
                r.get::<_, usize>(0)
            })? >= MAX_DEVICES_PER_HOST
        {
            return Err(Failure(409, "too_many_devices").into());
        }
        let id = id.unwrap_or_else(|| Uuid::new_v4().to_string());
        let platform = match device.platform {
            PushPlatform::Ios => "ios",
            PushPlatform::Android => "android",
        };
        let apns = match device.apns_environment {
            Some(ApnsEnvironment::Sandbox) => "sandbox",
            Some(ApnsEnvironment::Production) => "production",
            None => "",
        };
        tx.execute("INSERT INTO devices(id,host,device,platform,token,apns,updated) VALUES(?,?,?,?,?,?,?) ON CONFLICT(id) DO UPDATE SET platform=excluded.platform, token=excluded.token, apns=excluded.apns, updated=excluded.updated, dead=0",params![id,host,device.device_id.as_str(),platform,device.token,apns,now()])?;
        tx.commit()?;
        Ok(json!({"registrationId":id}))
    }

    pub fn list(&self, host: &str) -> Result<Value> {
        let conn = self.connection.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT id,device,platform,dead FROM devices WHERE host=? ORDER BY rowid")?;
        let devices=stmt.query_map([host],|r|Ok(json!({"registrationId":r.get::<_,String>(0)?,"deviceId":r.get::<_,String>(1)?,"platform":r.get::<_,String>(2)?,"dead":r.get::<_,bool>(3)?})))?.collect::<Result<Vec<_>,_>>()?;
        Ok(json!({"devices":devices}))
    }

    pub fn delete(&self, host: &str, id: &str) -> Result<()> {
        let mut conn = self.connection.lock().unwrap();
        let tx = conn.transaction()?;
        let old: Option<(String, u64)> = tx
            .query_row(
                "SELECT token,coalesce(badge,0) FROM devices WHERE host=? AND id=?",
                params![host, id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let (token, share) = old.ok_or(Failure(404, "not_found"))?;
        tx.execute("DELETE FROM devices WHERE id=?", [id])?;
        if share > 0 {
            let stamp = now();
            let payload = json!({"kind":"badge","badge":0,"notificationEpoch":format!("removed:{id}"),"notificationSeq":0,"source":"agent-task-complete","agentState":null,"title":"ruca","body":""});
            tx.execute("INSERT INTO jobs(device,notification,due,expires) SELECT id,?,?,? FROM devices WHERE token=? AND platform='ios' AND dead=0 AND updated>? LIMIT 1",params![payload.to_string(),stamp,stamp+NOTIFICATION_TTL_SECONDS*1000,token,stamp.saturating_sub(REGISTRATION_LEASE_MS)])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn enqueue(&self, host: &str, send: PushSendRequest) -> Result<Value> {
        let n = &send.notification;
        let stamp = now();
        let kind = n.kind.unwrap_or(PushNotificationKind::Alert);
        let mut content = serde_json::to_value(n)?;
        let fields = content.as_object_mut().unwrap();
        fields.remove("sound");
        fields.insert("kind".into(), serde_json::to_value(kind)?);
        let content = hex::encode(hash(content.to_string().as_bytes()));
        let id = hex::encode(hash(
            json!([host, kind, n.notification_epoch, n.notification_seq])
                .to_string()
                .as_bytes(),
        ));
        let mut conn = self.connection.lock().unwrap();
        let tx = conn.transaction()?;
        let existing = tx
            .query_row(
                "SELECT content,expires FROM events WHERE id=?",
                [&id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, u64>(1)?)),
            )
            .optional()?;
        let expires = existing.as_ref().map(|v| v.1).unwrap_or_else(|| {
            n.expires_at
                .map_or(u64::MAX, |v| v.get())
                .min(stamp + NOTIFICATION_TTL_SECONDS * 1000)
        });
        let quota = tx.query_row(
            "SELECT count(*) FROM events WHERE host=? AND created>?",
            params![host, stamp.saturating_sub(EVENT_QUOTA_WINDOW_MS)],
            |r| r.get::<_, u32>(0),
        )?;
        let mut results = Vec::new();
        for recipient in send.registration_ids.as_slice() {
            let device = recipient.as_str();
            let dead = tx
                .query_row(
                    "SELECT dead FROM devices WHERE id=? AND host=?",
                    params![device, host],
                    |r| r.get::<_, bool>(0),
                )
                .optional()?;
            let status = match dead {
                None => "error",
                Some(true) => "dead",
                _ if expires <= stamp || existing.as_ref().is_some_and(|v| v.0 != content) => {
                    "error"
                }
                _ => {
                    if let Some(badge) = n.badge {
                        tx.execute(
                            "UPDATE devices SET badge=?,badge_at=? WHERE id=?",
                            params![badge.get(), stamp, device],
                        )?;
                    }
                    if existing.is_none() && quota >= HOST_EVENTS_PER_WINDOW {
                        "rate_limited"
                    } else {
                        tx.execute("INSERT OR IGNORE INTO events(id,host,content,created,expires) VALUES(?,?,?,?,?)",params![id,host,content,stamp,expires])?;
                        let fresh = tx.execute(
                            "INSERT OR IGNORE INTO recipients(event,device) VALUES(?,?)",
                            params![id, device],
                        )? == 1;
                        if fresh {
                            if let Some(name) = &n.notification_id
                                && kind == PushNotificationKind::Dismiss
                            {
                                tx.execute("INSERT INTO dismissed VALUES(?,?,?,?,?) ON CONFLICT(host,epoch,name) DO UPDATE SET seq=MAX(seq,excluded.seq),created=excluded.created",params![host,n.notification_epoch.as_str(),name,n.notification_seq.get(),stamp])?;
                            }
                            tx.execute(
                                "INSERT INTO jobs(device,notification,due,expires) VALUES(?,?,?,?)",
                                params![device, serde_json::to_string(n)?, stamp, expires],
                            )?;
                        }
                        "queued"
                    }
                }
            };
            results.push(json!({"registrationId":device,"status":status}));
        }
        tx.commit()?;
        Ok(json!({"results":results}))
    }

    pub fn next(&self) -> Result<Option<Job>> {
        let conn = self.connection.lock().unwrap();
        let stamp = now();
        loop {
            let item=conn.query_row("SELECT j.id,d.id,d.host,d.platform,d.token,d.apns,j.expires,j.notification FROM jobs j JOIN devices d ON j.device=d.id WHERE d.dead=0 AND j.expires>? AND j.due<=? AND NOT EXISTS (SELECT 1 FROM jobs p WHERE p.device=j.device AND p.id<j.id AND p.expires>?) ORDER BY j.id LIMIT 1",params![stamp,stamp,stamp],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get::<_,String>(7)?))).optional()?;
            let Some((id, registration, host, platform, token, apns, expires, text)) = item else {
                return Ok(None);
            };
            let notification: PushNotification = serde_json::from_str(&text)?;
            if notification.kind != Some(PushNotificationKind::Dismiss)
                && let Some(name) = &notification.notification_id
                && conn
                    .query_row(
                        "SELECT seq FROM dismissed WHERE host=? AND epoch=? AND name=?",
                        params![host, notification.notification_epoch.as_str(), name],
                        |r| r.get::<_, u64>(0),
                    )
                    .optional()?
                    .is_some_and(|s| s >= notification.notification_seq.get())
            {
                conn.execute("DELETE FROM jobs WHERE id=?", [id])?;
                continue;
            }
            let badge = if platform == "ios" {
                conn.query_row("WITH shares AS (
                    SELECT host,badge,badge_at,updated,rowid AS id FROM devices
                    WHERE token=? AND platform='ios' AND dead=0 AND badge IS NOT NULL
                ), live AS (
                    SELECT badge,row_number() OVER (PARTITION BY host ORDER BY badge_at DESC,id DESC) AS seq
                    FROM shares WHERE updated>?
                )
                SELECT CASE WHEN EXISTS(SELECT 1 FROM shares)
                    THEN coalesce((SELECT sum(badge) FROM live WHERE seq=1),0) END",params![token,stamp.saturating_sub(REGISTRATION_LEASE_MS)],|r|r.get::<_,Option<u64>>(0))?.map(|n|n.min(MAX_BADGE_COUNT))
            } else {
                None
            };
            return Ok(Some(Job {
                id,
                registration,
                host,
                platform,
                token,
                apns,
                expires,
                notification,
                badge,
            }));
        }
    }

    pub fn finish(&self, job: &Job, outcome: Outcome) -> Result<()> {
        let mut conn = self.connection.lock().unwrap();
        let tx = conn.transaction()?;
        match outcome {
            Outcome::Dead => {
                tx.execute(
                    "UPDATE devices SET dead=1 WHERE id=? AND token=? AND platform=? AND apns=?",
                    params![job.registration, job.token, job.platform, job.apns],
                )?;
            }
            Outcome::Retry(delay) if now().saturating_add(delay) < job.expires => {
                tx.execute(
                    "UPDATE jobs SET due=? WHERE id=?",
                    params![now().saturating_add(delay.max(1000)), job.id],
                )?;
                tx.commit()?;
                return Ok(());
            }
            _ => (),
        }
        tx.execute("DELETE FROM jobs WHERE id=?", [job.id])?;
        tx.commit()?;
        Ok(())
    }

    pub fn prune(&self) -> Result<()> {
        let mut conn = self.connection.lock().unwrap();
        let tx = conn.transaction()?;
        let stamp = now();
        tx.execute(
            "DELETE FROM challenges WHERE expires<?",
            [stamp.saturating_sub(CLOCK_SKEW_TOLERANCE_MS)],
        )?;
        tx.execute(
            "DELETE FROM sessions WHERE expires<?",
            [stamp.saturating_sub(SESSION_TTL_MS)],
        )?;
        tx.execute(
            "DELETE FROM events WHERE created<?",
            [stamp.saturating_sub(SESSION_TTL_MS)],
        )?;
        tx.execute(
            "DELETE FROM dismissed WHERE created<?",
            [stamp.saturating_sub(SESSION_TTL_MS)],
        )?;
        tx.execute(
            "DELETE FROM jobs WHERE expires<=? OR device IN(SELECT id FROM devices WHERE dead=1)",
            [stamp],
        )?;
        tx.commit()?;
        Ok(())
    }
}
