//! Offline source fencing for managed Rust relay cells.
use crate::{
    Reply,
    auth::millis,
    bearer, body,
    director::origin,
    error,
    jwt::{Es256Keys, audience_matches},
    reply, required, tls_from_env,
};
use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use hyper::{Request, body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::{TokioIo, TokioTimer};
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    convert::Infallible,
    env, fs, io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpListener,
    sync::Semaphore,
    time::timeout,
};
use zeroize::Zeroizing;

const HEADER: &[u8] = br#"{"alg":"EdDSA","typ":"orca-relay-storage-fence+jws"}"#;
pub(crate) fn cell_id(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.as_bytes()[0].is_ascii_lowercase()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
fn lower_hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn operation_id(s: &str) -> bool {
    (8..=128).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ExpectedLease {
    generation: String,
    operation_id: String,
    request_digest: String,
}
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Command {
    v: u8,
    operation_id: String,
    fence_commit: String,
    target_cell_ids: Vec<String>,
    confirmation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expected_lease: Option<ExpectedLease>,
}
#[derive(Deserialize)]
struct Identity {
    iss: String,
    sub: String,
    aud: Value,
    exp: i64,
    iat: i64,
    nbf: Option<i64>,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Claims {
    v: u8,
    pub(super) operation_id: String,
    pub(super) fence_commit: String,
    pub(super) source_cell_id: String,
    pub(super) source_origin: String,
    pub(super) target_cell_ids: Vec<String>,
    fenced_at: i64,
}
struct Broker {
    dir: PathBuf,
    source: String,
    origin: String,
    targets: HashSet<String>,
    commit: String,
    signer: Ed25519KeyPair,
    keys: Es256Keys,
    issuer: String,
    audience: String,
    subject: String,
}
fn signing_key(path: &Path) -> Result<Ed25519KeyPair> {
    let key = Zeroizing::new(fs::read(path)?);
    Ed25519KeyPair::from_pkcs8_maybe_unchecked(&key)
        .map_err(|_| anyhow::anyhow!("expected PKCS#8 Ed25519 DER"))
}
impl Broker {
    fn load() -> Result<Self> {
        let source = required("ORCA_RELAY_FENCE_SOURCE_CELL_ID")?;
        let origin_url = required("ORCA_RELAY_FENCE_SOURCE_ORIGIN")?;
        origin(&origin_url)?;
        let dir = fs::canonicalize(required("ORCA_RELAY_FENCE_SOURCE_DATA_DIR")?)?;
        ensure!(dir.is_dir(), "expected a managed cell directory");
        let raw = required("ORCA_RELAY_FENCE_TARGET_CELL_IDS")?;
        let targets: HashSet<_> = raw.split(',').map(str::to_owned).collect();
        ensure!(
            cell_id(&source)
                && (1..=64).contains(&targets.len())
                && raw.split(',').count() == targets.len()
                && targets.iter().all(|id| cell_id(id) && id != &source),
            "invalid source or allowed targets"
        );
        let commit = required("ORCA_RELAY_FENCE_IMAGE_COMMIT")?;
        ensure!(lower_hex(&commit, 40), "invalid image commit");
        let audience = required("ORCA_RELAY_FENCE_REQUEST_AUDIENCE")?;
        let issuer = required("ORCA_RELAY_FENCE_REQUEST_ISSUER")?;
        let subject = required("ORCA_RELAY_FENCE_REQUEST_SUBJECT")?;
        ensure!(
            [&audience, &issuer, &subject]
                .iter()
                .all(|v| !v.trim().is_empty()),
            "empty operator identity setting"
        );
        Ok(Self {
            dir,
            source,
            origin: origin_url,
            targets,
            commit,
            audience,
            issuer,
            subject,
            keys: Es256Keys::new(&fs::read_to_string(required(
                "ORCA_RELAY_FENCE_JWKS_FILE",
            )?)?)?,
            signer: signing_key(Path::new(&required("ORCA_RELAY_FENCE_SIGNING_KEY_FILE")?))?,
        })
    }
    fn authorized(&self, token: &str) -> bool {
        let Some(c): Option<Identity> = self.keys.verify(token) else {
            return false;
        };
        let now = millis() / 1000;
        c.sub == self.subject
            && c.iss == self.issuer
            && audience_matches(&c.aud, &self.audience)
            && c.iat <= now
            && c.exp > now
            && now.saturating_sub(c.iat) <= 300
            && c.nbf.is_none_or(|nbf| nbf <= now)
    }
    fn validate(&self, cmd: &mut Command) -> Result<()> {
        ensure!(
            cmd.v == 1
                && operation_id(&cmd.operation_id)
                && lower_hex(&cmd.fence_commit, 40)
                && cmd.confirmation == "FENCE_SOURCE"
                && (1..=16).contains(&cmd.target_cell_ids.len())
                && cmd
                    .target_cell_ids
                    .iter()
                    .all(|id| self.targets.contains(id)),
            "invalid request"
        );
        cmd.target_cell_ids.sort();
        ensure!(
            !cmd.target_cell_ids.windows(2).any(|w| w[0] == w[1]),
            "duplicate target"
        );
        if let Some(l) = &cmd.expected_lease {
            ensure!(
                l.operation_id == cmd.operation_id
                    && lower_hex(&l.request_digest, 64)
                    && (1..=31).contains(&l.generation.len())
                    && !l.generation.starts_with('0')
                    && l.generation.bytes().all(|b| b.is_ascii_digit()),
                "invalid lease"
            );
        }
        Ok(())
    }
    // The same exclusive OS lock protects every serving relay process using this store.
    // A single SQLite transaction both fences future opens and saves the evidence.
    fn apply(&self, cmd: &Command) -> Result<Reply> {
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(self.dir.join("relay.lock"))?;
        let _store_lock = match crate::store::StoreLock::acquire(file) {
            Ok(guard) => guard,
            Err(fs::TryLockError::WouldBlock) => return Ok(error(409, "source_in_use")),
            Err(fs::TryLockError::Error(e)) => return Err(e.into()),
        };
        let mut db = Connection::open_with_flags(
            self.dir.join("relay.sqlite3"),
            OpenFlags::SQLITE_OPEN_READ_WRITE,
        )?;
        db.pragma_update(None, "synchronous", "FULL")?;
        let tx = db.transaction()?;
        let same_source: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM cell_identity WHERE singleton=1 AND managed=1 AND origin=?)", [&self.origin], |r| r.get(0))?;
        if !same_source {
            return Ok(error(409, "source_identity_mismatch"));
        }
        let request = serde_json::to_string(&(&self.origin, &self.source, cmd))?;
        let prior: Option<(String, String)> = tx
            .query_row(
                "SELECT request,receipt FROM source_fence WHERE singleton=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((saved, receipt)) = prior {
            return Ok(if saved == request {
                reply(200, serde_json::from_str(&receipt)?)
            } else {
                error(409, "source_already_fenced")
            });
        }
        let claims = Claims {
            v: 1,
            operation_id: cmd.operation_id.clone(),
            fence_commit: self.commit.clone(),
            source_cell_id: self.source.clone(),
            source_origin: self.origin.clone(),
            target_cell_ids: cmd.target_cell_ids.clone(),
            fenced_at: millis(),
        };
        let signed = format!(
            "{}.{}",
            B64.encode(HEADER),
            B64.encode(serde_json::to_vec(&claims)?)
        );
        let proof = format!(
            "{signed}.{}",
            B64.encode(self.signer.sign(signed.as_bytes()).as_ref())
        );
        let result = json!({"ok":true,"operationId":cmd.operation_id,"fenceCommit":self.commit,"proof":proof});
        tx.execute(
            "INSERT INTO source_fence VALUES(1,?,?)",
            params![request, serde_json::to_string(&result)?],
        )?;
        tx.commit()?;
        Ok(reply(200, result))
    }
}
pub(super) fn verified(receipt: &Value, public: &[u8]) -> Result<Claims> {
    let proof = receipt["proof"]
        .as_str()
        .context("missing signed fence proof")?;
    let (signed, signature) = proof.rsplit_once('.').context("invalid proof")?;
    let (header, payload) = signed.split_once('.').context("invalid proof")?;
    ensure!(header == B64.encode(HEADER), "invalid proof header");
    UnparsedPublicKey::new(&ED25519, public)
        .verify(signed.as_bytes(), &B64.decode(signature)?)
        .map_err(|_| anyhow::anyhow!("invalid fence signature"))?;
    let claims: Claims = serde_json::from_slice(&B64.decode(payload)?)?;
    ensure!(
        claims.v == 1
            && receipt["ok"] == true
            && receipt["operationId"] == claims.operation_id
            && receipt["fenceCommit"] == claims.fence_commit,
        "receipt does not match signed proof"
    );
    Ok(claims)
}
async fn route(req: Request<Incoming>, broker: Arc<Broker>) -> Reply {
    if req.uri().query().is_some() || req.uri().authority().is_some() {
        return error(400, "invalid_request");
    }
    match (req.method().as_str(), req.uri().path()) {
        ("GET", "/healthz") => reply(200, json!({"ok":true,"fenceCommit":broker.commit})),
        ("POST", "/v1/fence-source") => {
            if !bearer(&req).is_some_and(|t| broker.authorized(t)) {
                return error(401, "unauthorized");
            }
            let raw = match body(req, 8192).await {
                Ok(v) => v,
                Err(r) => return r,
            };
            let Ok(mut cmd) = serde_json::from_value::<Command>(raw) else {
                return error(400, "invalid_request");
            };
            if broker.validate(&mut cmd).is_err() {
                return error(400, "invalid_request");
            }
            if cmd.fence_commit != broker.commit {
                return error(409, "fence_commit_mismatch");
            }
            // This provider has no outstanding remote mutation lease to take over.
            if cmd.expected_lease.is_some() {
                return error(409, "mutation_lease_conflict");
            }
            match tokio::task::spawn_blocking(move || broker.apply(&cmd)).await {
                Ok(Ok(result)) => result,
                _ => error(503, "source_storage_unavailable"),
            }
        }
        _ => error(404, "not_found"),
    }
}
async fn connection<I: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    io: I,
    broker: Arc<Broker>,
) {
    let _ = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(10))
        .max_buf_size(16 * 1024)
        .serve_connection(
            TokioIo::new(io),
            service_fn(move |req| {
                let broker = broker.clone();
                async move { Ok::<_, Infallible>(route(req, broker).await) }
            }),
        )
        .await;
}
/// Run the broker, extract its public verification key or verify a saved receipt.
pub async fn run() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [cmd, key] if cmd == "public-key" => {
            let signer = signing_key(Path::new(key))?;
            println!("{}", B64.encode(signer.public_key().as_ref()));
            return Ok(());
        }
        [cmd, key, receipt] if cmd == "verify-proof" => {
            let raw = fs::read_to_string(key)?;
            let public = B64.decode(raw.trim())?;
            let receipt: Value = serde_json::from_slice(&fs::read(receipt)?)?;
            println!("{}", serde_json::to_string(&verified(&receipt, &public)?)?);
            return Ok(());
        }
        [] => {}
        _ => anyhow::bail!(
            "usage: orca-relay-fence-broker [public-key <pkcs8.der> | verify-proof <public-key> <receipt.json>]"
        ),
    }
    let _ = rustls::crypto::ring::default_provider().install_default();
    let broker = Arc::new(Broker::load()?);
    let tls = tls_from_env()?;
    let host = env::var("HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let port = env::var("PORT")
        .unwrap_or_else(|_| "8080".into())
        .parse::<u16>()?;
    let listener = TcpListener::bind((host, port)).await?;
    ensure!(
        tls.is_some() || listener.local_addr()?.ip().is_loopback(),
        "TLS is required for a network-facing fence broker"
    );
    println!(
        "{}",
        json!({"event":"listening","port":listener.local_addr()?.port()})
    );
    let permits = Arc::new(Semaphore::new(32));
    let shutdown = async {
        #[cfg(unix)]
        {
            let mut term =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
            tokio::select! {r=tokio::signal::ctrl_c()=>r?,_=term.recv()=>{}}
        }
        #[cfg(not(unix))]
        {
            tokio::signal::ctrl_c().await?;
        }
        Ok::<(), io::Error>(())
    };
    tokio::pin!(shutdown);
    loop {
        let (stream, _) = tokio::select! {done=&mut shutdown=>{done?;return Ok(())}, next=listener.accept()=>next?};
        let Ok(permit) = permits.clone().try_acquire_owned() else {
            continue;
        };
        let broker = broker.clone();
        let tls = tls.clone();
        tokio::spawn(async move {
            let _permit = permit;
            if let Some(tls) = tls {
                if let Ok(Ok(io)) = timeout(Duration::from_secs(5), tls.accept(stream)).await {
                    connection(io, broker).await
                }
            } else {
                connection(stream, broker).await
            }
        });
    }
}

#[cfg(test)]
pub(super) fn fixture(dir: &Path, origin: &str, jwks: &str) -> Result<(Vec<u8>, Value)> {
    let rng = ring::rand::SystemRandom::new();
    let doc = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    let signer = Ed25519KeyPair::from_pkcs8(doc.as_ref()).unwrap();
    let public = signer.public_key().as_ref().to_vec();
    let broker = Broker {
        dir: dir.into(),
        source: "east".into(),
        origin: origin.into(),
        targets: HashSet::from(["west".into()]),
        commit: "1".repeat(40),
        signer,
        keys: Es256Keys::new(jwks)?,
        issuer: "test".into(),
        audience: "broker".into(),
        subject: "test".into(),
    };
    let mut cmd = Command {
        v: 1,
        operation_id: "loopback-evacuation".into(),
        fence_commit: broker.commit.clone(),
        target_cell_ids: vec!["west".into()],
        confirmation: "FENCE_SOURCE".into(),
        expected_lease: None,
    };
    broker.validate(&mut cmd)?;
    let response = broker.apply(&cmd)?;
    ensure!(response.status() == 200, "fixture source refused fencing");
    let receipt = Connection::open(dir.join("relay.sqlite3"))?.query_row(
        "SELECT receipt FROM source_fence",
        [],
        |r| r.get::<_, String>(0),
    )?;
    Ok((public, serde_json::from_str(&receipt)?))
}
