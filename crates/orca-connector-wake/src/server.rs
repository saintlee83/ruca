use crate::{
    auth::{Auth, valid_host},
    store::{Counts, Receipt, Store},
};
use anyhow::{Context, Result};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt, stream};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Request, Response,
    body::{Bytes, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use rustls::{
    ServerConfig,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    convert::Infallible,
    env, fs,
    net::IpAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpListener,
    sync::{Semaphore, mpsc, oneshot, watch},
    time::timeout,
};
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message,
        handshake::server::create_response_with_body,
        protocol::{CloseFrame, Role, WebSocketConfig},
    },
};
use zeroize::Zeroizing;
const WAKE: &str = r#"{"type":"wake"}"#;
const KEEPALIVE: &str = r#"{"type":"keepalive"}"#;
const ACK: &str = r#"{"type":"keepalive-ack"}"#;
const BODY_MAX: usize = 256 * 1024;
type Reply = Response<Full<Bytes>>;
type SendAck = oneshot::Sender<bool>;
type Socket = WebSocketStream<TokioIo<hyper::upgrade::Upgraded>>;
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
struct Session {
    send: mpsc::Sender<SendAck>,
    _life: watch::Sender<()>,
}
struct Limits {
    minute: i64,
    peers: HashMap<IpAddr, usize>,
}
struct Service {
    auth: Auth,
    store: Mutex<Store>,
    sessions: Mutex<HashMap<String, Session>>,
    rates: Mutex<Limits>,
    sockets: Arc<Semaphore>,
    http: Arc<Semaphore>,
}
impl Service {
    fn admit(&self, ip: IpAddr) -> bool {
        let mut rates = self.rates.lock().unwrap();
        let minute = now() / 60;
        if rates.minute != minute {
            rates.minute = minute;
            rates.peers.clear()
        }
        if rates.peers.len() >= 16_384 && !rates.peers.contains_key(&ip) {
            return false;
        }
        let used = rates.peers.entry(ip).or_default();
        if *used >= 300 {
            return false;
        }
        *used += 1;
        true
    }
    async fn wake(&self, host: String) -> Counts {
        let sender = self
            .sessions
            .lock()
            .unwrap()
            .get(&host)
            .map(|s| s.send.clone());
        let Some(sender) = sender else {
            return Counts {
                no_socket: 1,
                ..Counts::default()
            };
        };
        let (tx, rx) = oneshot::channel();
        let delivered = sender.try_send(tx).is_ok()
            && matches!(timeout(Duration::from_secs(3), rx).await, Ok(Ok(true)));
        Counts {
            delivered: usize::from(delivered),
            error: usize::from(!delivered),
            no_socket: 0,
        }
    }
    async fn deliver(&self, id: &str, hosts: HashSet<String>) -> Result<Counts> {
        let counts = stream::iter(hosts)
            .map(|host| self.wake(host))
            .buffer_unordered(50)
            .fold(Counts::default(), |mut total, v| async move {
                total.delivered += v.delivered;
                total.no_socket += v.no_socket;
                total.error += v.error;
                total
            })
            .await;
        self.store.lock().unwrap().finish(id, counts)?;
        Ok(counts)
    }
}
fn reply(status: u16, v: Value) -> Reply {
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .header("cache-control", "no-store")
        .body(Full::new(Bytes::from(v.to_string())))
        .unwrap()
}
fn error(status: u16, kind: &str) -> Reply {
    reply(status, json!({"error":kind}))
}
fn bearer(req: &Request<Incoming>) -> Option<&str> {
    let h = req.headers();
    if h.get_all("authorization").iter().count() != 1 {
        return None;
    }
    h.get("authorization")?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}
async fn push(mut req: Request<Incoming>, svc: Arc<Service>) -> Reply {
    let Some(token) = bearer(&req)
        .filter(|s| s.len() <= 8192)
        .map(|s| Zeroizing::new(s.to_owned()))
    else {
        return error(401, "unauthorized");
    };
    let Some(length) = req
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok()?.parse::<usize>().ok())
        .filter(|l| *l <= BODY_MAX)
    else {
        return error(401, "unauthorized");
    };
    let raw = match timeout(
        Duration::from_secs(5),
        Limited::new(req.body_mut(), BODY_MAX).collect(),
    )
    .await
    {
        Ok(Ok(body)) => body.to_bytes(),
        _ => return error(401, "unauthorized"),
    };
    if raw.len() != length {
        return error(401, "unauthorized");
    }
    let Some((id, expires)) = svc.auth.admin(&token, &raw, now()) else {
        return error(401, "unauthorized");
    };
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Batch {
        hosts: Vec<String>,
    }
    let Ok(batch) = serde_json::from_slice::<Batch>(&raw) else {
        return error(400, "invalid_hosts");
    };
    if !(1..=500).contains(&batch.hosts.len()) || !batch.hosts.iter().all(|h| valid_host(h)) {
        return error(400, "invalid_hosts");
    }
    let hosts: HashSet<_> = batch.hosts.into_iter().collect();
    let receipt = svc.store.lock().unwrap().begin(&id, expires, hosts.len());
    match receipt {
        Ok(Receipt::Completed(c)) => reply(200, json!(c)),
        Ok(Receipt::Pending) => {
            let mut r = error(503, "wake_in_progress");
            r.headers_mut().insert("retry-after", "1".parse().unwrap());
            r
        }
        Ok(Receipt::New) => {
            match tokio::spawn(async move { svc.deliver(&id, hosts).await }).await {
                Ok(Ok(c)) => reply(200, json!(c)),
                _ => error(503, "wake_unavailable"),
            }
        }
        Err(_) => error(503, "wake_unavailable"),
    }
}
async fn send(ws: &mut Socket, msg: Message) -> bool {
    matches!(
        timeout(Duration::from_secs(2), ws.send(msg)).await,
        Ok(Ok(()))
    )
}
async fn socket(
    mut ws: Socket,
    svc: Arc<Service>,
    host: String,
    channel: mpsc::Sender<SendAck>,
    mut pending: mpsc::Receiver<SendAck>,
    mut replaced: watch::Receiver<()>,
) {
    let close = loop {
        tokio::select! {
            biased;
            _ = replaced.changed() => break Some((4409, "replaced")),
            next = pending.recv() => {
                let Some(ack) = next else { break None };
                let ok = send(&mut ws, Message::text(WAKE)).await;
                let _ = ack.send(ok);
                if !ok { break None; }
            }
            frame = ws.next() => match frame {
                Some(Ok(Message::Text(text))) if text == KEEPALIVE => {
                    if !send(&mut ws, Message::text(ACK)).await { break None; }
                }
                Some(Err(tokio_tungstenite::tungstenite::Error::Capacity(_))) => {
                    break Some((1009, "frame too big"));
                }
                Some(Ok(Message::Ping(_))) => {
                    if !matches!(timeout(Duration::from_secs(2), ws.flush()).await, Ok(Ok(()))) {
                        break None;
                    }
                }
                Some(Ok(Message::Text(_) | Message::Binary(_) | Message::Pong(_))) => {}
                _ => break None,
            }
        }
    };
    {
        let mut sessions = svc.sessions.lock().unwrap();
        if sessions
            .get(&host)
            .is_some_and(|s| s.send.same_channel(&channel))
        {
            sessions.remove(&host);
        }
    }
    if let Some((code, why)) = close {
        let _ = send(
            &mut ws,
            Message::Close(Some(CloseFrame {
                code: code.into(),
                reason: why.into(),
            })),
        )
        .await;
    }
}
async fn route(mut req: Request<Incoming>, svc: Arc<Service>, ip: IpAddr) -> Reply {
    if req.uri().query().is_some() || req.uri().authority().is_some() {
        return error(400, "invalid_request");
    }
    match (req.method().as_str(), req.uri().path()) {
        ("GET", "/health") => reply(200, json!({"ok":true})),
        ("GET", "/__health/object") => {
            if !svc.admit(ip) {
                return error(429, "rate_limited");
            }
            let ok = svc.store.lock().unwrap().ready();
            reply(if ok { 200 } else { 503 }, json!({"ok":ok}))
        }
        ("POST", "/__admin/wake") => push(req, svc).await,
        ("GET", "/v1/connector/wake") => {
            if !svc.admit(ip) {
                return error(429, "rate_limited");
            }
            let h = req.headers();
            if [
                "sec-websocket-key",
                "sec-websocket-version",
                "upgrade",
                "host",
            ]
            .iter()
            .any(|k| h.get_all(*k).iter().count() != 1)
                || h.get("sec-websocket-key").is_none_or(|v| {
                    STANDARD
                        .decode(v.as_bytes())
                        .map_or(true, |b| b.len() != 16)
                })
                || h.contains_key("transfer-encoding")
                || h.get("content-length").is_some_and(|n| n != "0")
            {
                return error(426, "websocket_required");
            }
            let Some(host) = bearer(&req).and_then(|t| svc.auth.host(t, now())) else {
                return error(401, "invalid_wake_token");
            };
            let Ok(permit) = svc.sockets.clone().try_acquire_owned() else {
                return error(429, "rate_limited");
            };
            let Ok(response) = create_response_with_body(&req, || Full::new(Bytes::new())) else {
                return error(426, "websocket_required");
            };
            let upgrade = hyper::upgrade::on(&mut req);
            let (send, pending) = mpsc::channel(2);
            let (life, replaced) = watch::channel(());
            svc.sessions.lock().unwrap().insert(
                host.clone(),
                Session {
                    send: send.clone(),
                    _life: life,
                },
            );
            tokio::spawn(async move {
                let _permit = permit;
                if let Ok(Ok(io)) = timeout(Duration::from_secs(5), upgrade).await {
                    let config = WebSocketConfig::default()
                        .max_message_size(Some(1024))
                        .max_frame_size(Some(1024))
                        .read_buffer_size(4096);
                    let ws = WebSocketStream::from_raw_socket(
                        TokioIo::new(io),
                        Role::Server,
                        Some(config),
                    )
                    .await;
                    socket(ws, svc, host, send, pending, replaced).await;
                } else {
                    let mut sessions = svc.sessions.lock().unwrap();
                    if sessions
                        .get(&host)
                        .is_some_and(|s| s.send.same_channel(&send))
                    {
                        sessions.remove(&host);
                    }
                }
            });
            response
        }
        (_, "/v1/connector/wake" | "/__admin/wake" | "/__health/object") => {
            error(405, "method_not_allowed")
        }
        _ => error(404, "not_found"),
    }
}
async fn connection<I: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    io: I,
    svc: Arc<Service>,
    ip: IpAddr,
) {
    let _ = http1::Builder::new()
        .max_buf_size(16 * 1024)
        .timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(10))
        .serve_connection(
            TokioIo::new(io),
            service_fn(move |req| {
                let svc = svc.clone();
                async move { Ok::<_, Infallible>(route(req, svc, ip).await) }
            }),
        )
        .with_upgrades()
        .await;
}
pub async fn run() -> Result<()> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let jwks = match ruca_env::var_os("RUCA_WAKE_JWKS_FILE") {
        Some(file) => fs::read_to_string(file)?,
        None => env::var("WAKE_JWKS").context("missing wake JWKS")?,
    };
    fn secret(key: &str) -> Result<Option<Zeroizing<String>>> {
        if let Some(path) = env::var_os(format!("{key}_FILE")) {
            let text = Zeroizing::new(fs::read_to_string(path)?);
            return Ok(Some(Zeroizing::new(
                text.trim_end_matches(['\n', '\r']).to_owned(),
            )));
        }
        Ok(env::var(key).ok().map(Zeroizing::new))
    }
    let primary =
        secret("WAKE_ADMIN_KEY")?.context("missing WAKE_ADMIN_KEY or WAKE_ADMIN_KEY_FILE")?;
    let next = secret("WAKE_ADMIN_KEY_NEXT")?;
    let keys: Vec<&str> = std::iter::once(primary.as_str())
        .chain(next.as_ref().map(|k| k.as_str()).filter(|k| !k.is_empty()))
        .collect();
    let auth = Auth::new(
        &jwks,
        env::var("WAKE_AUTH_ISSUER").ok(),
        env::var("WAKE_ADMIN_ISSUER")?,
        &keys,
    )?;
    let dir = ruca_env::var_os("RUCA_WAKE_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("data/connector-wake"));
    let svc = Arc::new(Service {
        auth,
        store: Mutex::new(Store::open(&dir)?),
        sessions: Mutex::new(HashMap::new()),
        rates: Mutex::new(Limits {
            minute: 0,
            peers: HashMap::new(),
        }),
        sockets: Arc::new(Semaphore::new(512)),
        http: Arc::new(Semaphore::new(256)),
    });
    let tls = match (env::var_os("TLS_CERT_FILE"), env::var_os("TLS_KEY_FILE")) {
        (Some(cert), Some(key)) => Some(TlsAcceptor::from(Arc::new(
            ServerConfig::builder()
                .with_no_client_auth()
                .with_single_cert(
                    CertificateDer::pem_file_iter(cert)?
                        .collect::<std::result::Result<Vec<_>, _>>()?,
                    PrivateKeyDer::from_pem_file(key)?,
                )?,
        ))),
        (None, None) => None,
        _ => anyhow::bail!("TLS_CERT_FILE and TLS_KEY_FILE must be supplied together"),
    };
    let port = env::var("PORT")
        .unwrap_or_else(|_| "8080".into())
        .parse::<u16>()?;
    let listener = TcpListener::bind((
        env::var("HOST").unwrap_or_else(|_| "127.0.0.1".into()),
        port,
    ))
    .await?;
    println!(
        "{}",
        json!({"event":"listening","port":listener.local_addr()?.port()})
    );
    let mut sweep = tokio::time::interval(Duration::from_secs(30));
    let shutdown = async {
        #[cfg(unix)]
        {
            let mut term =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
            tokio::select! {r=tokio::signal::ctrl_c()=>r?,_=term.recv()=>{}}
        }
        #[cfg(not(unix))]
        tokio::signal::ctrl_c().await?;
        Ok::<(), std::io::Error>(())
    };
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            done = &mut shutdown => {
                done?;
                return Ok(());
            }
            _ = sweep.tick() => svc.store.lock().unwrap().prune(now())?,
            next = listener.accept() => {
                let (stream,peer) = next?;
                let Ok(permit) = svc.http.clone().try_acquire_owned() else { continue };
                stream.set_nodelay(true)?;
                let svc = svc.clone();
                let tls = tls.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    if let Some(tls) = tls {
                        if let Ok(Ok(io)) = timeout(Duration::from_secs(5), tls.accept(stream)).await {
                            connection(io, svc, peer.ip()).await;
                        }
                    } else {
                        connection(stream, svc, peer.ip()).await;
                    }
                });
            }
        }
    }
}
