//! Orca relay cells and director. Host credentials and assignment generations are durable.
mod auth;
mod director;
mod drain;
mod evacuation;
pub mod fence;
pub mod jwt;
mod postgres;
mod store;
mod wire;
use anyhow::{Context, Result, ensure};
use auth::{Verifier, hash, host_id, millis, token, token_shape};
use base64::{Engine as _, engine::general_purpose::STANDARD};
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
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    convert::Infallible,
    env, fs,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpListener,
    sync::{Semaphore, watch},
    time::timeout,
};
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        handshake::server::create_response_with_body,
        protocol::{Role, WebSocketConfig},
    },
};
use wire::fields;

struct State {
    store: store::Store,
    seats: HashMap<String, wire::Seat>,
    rates: HashMap<String, usize>,
    minute: i64,
    boot: i64,
}
impl State {
    fn admit(&mut self, key: String, limit: usize) -> bool {
        let minute = millis() / 60000;
        if minute != self.minute {
            self.rates.clear();
            self.minute = minute
        }
        if self.rates.len() >= 16384 && !self.rates.contains_key(&key) {
            return false;
        }
        let n = self.rates.entry(key).or_default();
        if *n >= limit {
            return false;
        }
        *n += 1;
        true
    }
}
pub struct Cell {
    origin: String,
    region: String,
    role: director::Role,
    routes: Option<postgres::Routes>,
    verifier: Verifier,
    ingress_keys: Vec<ring::hmac::Key>,
    state: Mutex<State>,
    http: Arc<Semaphore>,
    sockets: Arc<Semaphore>,
}
impl Cell {
    pub fn new(
        dir: &Path,
        origin: String,
        region: String,
        jwks: &str,
        issuer: Option<String>,
        audience: String,
        ingress_secrets: &[String],
    ) -> Result<Arc<Self>> {
        director::origin(&origin)?;
        ensure!(
            region == "us-central1" || region == "asia-east2",
            "unsupported region"
        );
        let mut ingress_keys = Vec::new();
        for key in ingress_secrets {
            ensure!(key.encode_utf16().count() >= 32, "ingress secret too short");
            ingress_keys.push(ring::hmac::Key::new(
                ring::hmac::HMAC_SHA256,
                key.as_bytes(),
            ));
        }
        libsodium_rs::ensure_init()?;
        let store = store::Store::open(dir)?;
        store.ensure_unfenced()?;
        store.clean()?;
        Ok(Arc::new(Self {
            origin,
            region,
            role: director::Role::Standalone,
            routes: None,
            ingress_keys,
            verifier: Verifier::new(jwks, issuer, audience)?,
            state: Mutex::new(State {
                store,
                seats: HashMap::new(),
                rates: HashMap::new(),
                minute: 0,
                boot: millis(),
            }),
            http: Arc::new(Semaphore::new(256)),
            sockets: Arc::new(Semaphore::new(128)),
        }))
    }
}
type Reply = Response<Full<Bytes>>;
fn reply(status: u16, v: Value) -> Reply {
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .header("cache-control", "no-store")
        .body(Full::new(Bytes::from(v.to_string())))
        .unwrap()
}
fn error(status: u16, code: &str) -> Reply {
    reply(status, json!({"error":code}))
}
fn bearer(req: &Request<Incoming>) -> Option<&str> {
    if req.headers().get_all("authorization").iter().count() != 1 {
        return None;
    }
    req.headers()
        .get("authorization")?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}
async fn body(req: Request<Incoming>, limit: usize) -> std::result::Result<Value, Reply> {
    let raw = match timeout(
        Duration::from_secs(5),
        Limited::new(req.into_body(), limit).collect(),
    )
    .await
    {
        Ok(Ok(b)) => b.to_bytes(),
        Ok(Err(_)) => return Err(error(413, "request_too_large")),
        Err(_) => return Err(error(408, "request_timeout")),
    };
    serde_json::from_slice(&raw).map_err(|_| error(400, "invalid_request"))
}
enum Kind {
    Control(Box<auth::Claims>),
    Phone(String),
    Data(String),
}
async fn route(mut req: Request<Incoming>, cell: Arc<Cell>, ip: IpAddr, director: bool) -> Reply {
    let path = req.uri().path().to_owned();
    if req.uri().query().is_some() || req.uri().authority().is_some() {
        return error(400, "invalid_request");
    }
    if req.method() == "GET" && path == "/health" {
        return reply(200, json!({"ok":true,"connectionCapacityProtocol":2}));
    }
    let ingress = req
        .headers()
        .get("x-orca-ingress")
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| auth::ingress(raw, &cell.ingress_keys, millis()));
    let ip = ingress.map_or(ip, |(_, ip)| ip);
    let proof_origin = ingress
        .map_or(cell.origin.as_str(), |(origin, _)| origin)
        .to_owned();
    if req.method() == "GET" && path == "/__health/object" {
        let ok = cell.state.lock().unwrap().store.ready();
        return reply(if ok { 200 } else { 503 }, json!({"ok":ok}));
    }
    if req.method() == "GET" && path == "/v1/regions" {
        return reply(200, cell.region_catalog());
    }
    if req.method() == "POST"
        && let Some(operation) = path.strip_prefix("/internal/director/")
    {
        return cell.internal(req, operation).await;
    }
    if req.method() == "POST" && matches!(cell.role, director::Role::Managed(_)) {
        return error(404, "not_found");
    }
    if req.method() == "POST" && path == "/v1/assign" {
        let Some(c) = bearer(&req).and_then(|s| cell.verifier.verify(s)) else {
            return error(401, "invalid_token");
        };
        let v = match body(req, 4096).await {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !fields(
            &v,
            &["v", "relayHostId"],
            &["preferredRegion", "reconnect", "regionCorrection"],
        ) || v["v"] != 1
            || !v["relayHostId"].as_str().is_some_and(host_id)
            || v.get("reconnect").is_some_and(|v| !v.is_boolean())
            || v.get("preferredRegion")
                .is_some_and(|v| !matches!(v.as_str(), Some("us-central1" | "asia-east2")))
        {
            return error(400, "invalid_request");
        }
        if v["relayHostId"] != c.host {
            return error(403, "host_identity_mismatch");
        }
        return match cell.assign_origin(&c, v["preferredRegion"].as_str()).await {
            Ok((origin, epoch)) => reply(
                200,
                json!({"v":1,"assignmentEpoch":epoch,"cellUrl":origin,"lease":format!("edl1.{}",token())}),
            ),
            _ => error(503, "assignment_temporarily_unavailable"),
        };
    }
    if req.method() == "POST" && path == "/v1/resolve" {
        if !cell
            .state
            .lock()
            .unwrap()
            .admit(format!("resolve:{ip}"), 180)
        {
            return error(429, "rate_limited");
        }
        let v = match body(req, 4096).await {
            Ok(v) => v,
            Err(r) => return r,
        };
        let host = v["relayHostId"].as_str().unwrap_or("");
        let raw = v["resumeToken"].as_str().unwrap_or("");
        if !fields(&v, &["v", "relayHostId", "resumeToken"], &[])
            || v["v"] != 1
            || !host_id(host)
            || !token_shape(raw)
        {
            return error(400, "invalid_request");
        }
        return match cell
            .verified_origin(host, &hash(raw.as_bytes()), director::Credential::Resume)
            .await
        {
            Ok(Some((origin, epoch))) => reply(
                200,
                json!({"v":1,"assignmentEpoch":epoch,"cellUrl":origin,"leaseExpiresAt":millis()+90_000}),
            ),
            Ok(None) => error(401, "invalid_credential"),
            Err(_) => error(503, "assignment_temporarily_unavailable"),
        };
    }
    if req.method() != "GET" {
        return error(404, "not_found");
    }
    let kind = if path == "/v1/host/control" && !director {
        let Some(c) = bearer(&req).and_then(|s| cell.verifier.verify(s)) else {
            return error(401, "invalid_token");
        };
        Kind::Control(Box::new(c))
    } else if let Some(host) = path.strip_prefix("/v1/connect/") {
        if !host_id(host) {
            return error(429, "invalid_host");
        }
        Kind::Phone(host.into())
    } else if let Some(id) = path.strip_prefix("/v1/host/data/").filter(|_| !director) {
        let mut pieces = id.split('.');
        if !pieces.next().is_some_and(host_id)
            || !pieces
                .next()
                .is_some_and(|s| s.len() == 1 && matches!(s.as_bytes()[0], b'0'..=b'7'))
            || pieces
                .next()
                .is_none_or(|s| uuid::Uuid::parse_str(s).is_err())
            || pieces.next().is_some()
        {
            return error(429, "invalid_connection");
        }
        Kind::Data(id.into())
    } else {
        return error(404, "not_found");
    };
    if !cell
        .state
        .lock()
        .unwrap()
        .admit(format!("upgrade:{ip}"), 600)
    {
        return error(429, "rate_limited");
    }
    let Ok(permit) = cell.sockets.clone().try_acquire_owned() else {
        return error(429, "rate_limited");
    };
    let headers = req.headers();
    if [
        "sec-websocket-key",
        "sec-websocket-version",
        "upgrade",
        "host",
    ]
    .iter()
    .any(|k| headers.get_all(*k).iter().count() != 1)
        || headers.get("sec-websocket-key").is_none_or(|v| {
            STANDARD
                .decode(v.as_bytes())
                .map_or(true, |b| b.len() != 16)
        })
        || headers.contains_key("transfer-encoding")
        || headers.get("content-length").is_some_and(|n| n != "0")
    {
        return error(426, "websocket_required");
    }
    let Ok(reply) = create_response_with_body(&req, || Full::new(Bytes::new())) else {
        return error(426, "websocket_required");
    };
    let details = headers
        .get("x-orca-host-capabilities")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(',')
                .take(16)
                .any(|s| s.trim() == "pending-conn-details")
        });
    let upgrade = hyper::upgrade::on(&mut req);
    tokio::spawn(async move {
        let _permit = permit;
        let Ok(Ok(io)) = timeout(Duration::from_secs(5), upgrade).await else {
            return;
        };
        let max = if matches!(kind, Kind::Control(_)) {
            1024 * 1024
        } else {
            8 * 1024 * 1024
        };
        let cfg = WebSocketConfig::default()
            .read_buffer_size(8192)
            .write_buffer_size(8192)
            .max_message_size(Some(max))
            .max_frame_size(Some(max));
        let ws = WebSocketStream::from_raw_socket(TokioIo::new(io), Role::Server, Some(cfg)).await;
        let _ = match kind {
            Kind::Control(c) => wire::control(ws, cell, *c, details, &proof_origin).await,
            Kind::Phone(host) => wire::phone(ws, cell, host, director).await,
            Kind::Data(id) => wire::data(ws, cell, id).await,
        };
    });
    reply
}
async fn connection<I: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    io: I,
    cell: Arc<Cell>,
    ip: IpAddr,
    director: bool,
) {
    let service = service_fn(move |req| {
        let cell = cell.clone();
        async move { Ok::<_, Infallible>(route(req, cell, ip, director).await) }
    });
    let _ = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(10))
        .max_buf_size(16 * 1024)
        .serve_connection(TokioIo::new(io), service)
        .with_upgrades()
        .await;
}
pub async fn serve(
    listener: TcpListener,
    cell: Arc<Cell>,
    tls: Option<TlsAcceptor>,
    director: bool,
    mut stop: watch::Receiver<()>,
) -> Result<()> {
    let mut sweep = tokio::time::interval(Duration::from_secs(300));
    loop {
        tokio::select! {
            _=stop.changed()=>{cell.state.lock().unwrap().seats.clear();return Ok(())}
            _=sweep.tick()=>{cell.state.lock().unwrap().store.clean()?;}
            next=listener.accept()=>{
                let (stream,peer)=next?;let Ok(permit)=cell.http.clone().try_acquire_owned()else{continue};
                let cell=cell.clone();let tls=tls.clone();stream.set_nodelay(true)?;
                let mut stopping=stop.clone();
                tokio::spawn(async move{
                    let _permit=permit;
                    let serve_connection=async {
                    if let Some(tls)=tls{
                        if let Ok(Ok(io))=timeout(Duration::from_secs(10),tls.accept(stream)).await{connection(io,cell,peer.ip(),director).await}
                    }else{connection(stream,cell,peer.ip(),director).await}
                    };
                    tokio::select!{_ = stopping.changed()=>{}, _ = serve_connection=>{}}
                });
            }
        }
    }
}
fn required(key: &str) -> Result<String> {
    ruca_env::var(key).with_context(|| format!("missing {key}"))
}
fn tls_from_env() -> Result<Option<TlsAcceptor>> {
    match (env::var_os("TLS_CERT_FILE"), env::var_os("TLS_KEY_FILE")) {
        (Some(cert), Some(key)) => Ok(Some(TlsAcceptor::from(Arc::new(
            ServerConfig::builder()
                .with_no_client_auth()
                .with_single_cert(
                    CertificateDer::pem_file_iter(cert)?
                        .collect::<std::result::Result<Vec<_>, _>>()?,
                    PrivateKeyDer::from_pem_file(key)?,
                )?,
        )))),
        (None, None) => Ok(None),
        _ => anyhow::bail!("TLS_CERT_FILE and TLS_KEY_FILE must be supplied together"),
    }
}
pub async fn run() -> Result<()> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let shared_config = env::var_os("RUCA_RELAY_DIRECTOR_POSTGRES_FILE");
    let dir = ruca_env::var_os("RUCA_RELAY_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("./data/relay-rust"));
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.first().is_some_and(|a| a == "drain") {
        let usage =
            "usage: ruca-relay-edge drain <start|status|cancel> <cell-id> <relay-host-id>...";
        ensure!((4..=67).contains(&args.len()), "{usage}");
        let action = match args[1].to_str() {
            Some("start") => drain::Action::Start,
            Some("status") => drain::Action::Status,
            Some("cancel") => drain::Action::Cancel,
            _ => anyhow::bail!("{usage}"),
        };
        let cell = args[2].to_str().context("invalid cell ID")?;
        let hosts = args[3..]
            .iter()
            .map(|v| {
                v.to_str()
                    .map(str::to_owned)
                    .context("invalid relay host ID")
            })
            .collect::<Result<_>>()?;
        let request = drain::Request {
            action,
            relay_host_ids: hosts,
        };
        request.validate()?;
        let director::Role::Director(d) =
            director::Role::from_env(&required("RUCA_RELAY_CELL_URL")?)?
        else {
            anyhow::bail!("drain needs the director inventory and the selected cell's key");
        };
        println!("{}", d.cohort(cell, &request).await?);
        return Ok(());
    }
    if args.first().is_some_and(|a| a == "evacuate") {
        ensure!(
            shared_config.is_none(),
            "PostgreSQL routes require a coordinated database migration"
        );
        return evacuation::command(&dir, &args[1..]);
    }
    if !args.is_empty() {
        ensure!(
            args.len() == 3 && args[0] == "import-placements",
            "usage: ruca-relay-edge [import-placements <stopped-cell-data-dir> <cell-origin>]"
        );
        let origin = args[2].to_str().context("invalid cell origin")?;
        let director::Role::Director(d) =
            director::Role::from_env(&required("RUCA_RELAY_CELL_URL")?)?
        else {
            anyhow::bail!("import needs the director inventory")
        };
        ensure!(
            shared_config.is_none(),
            "SQLite import is available only on local directors"
        );
        d.require_cell(origin)?;
        let count = store::Store::open(&dir)?.import_placements(Path::new(&args[1]), origin)?;
        println!("{}", json!({"placementsChecked":count,"cellUrl":origin}));
        return Ok(());
    }
    let tls = tls_from_env()?;
    let jwks = match ruca_env::var_os("RUCA_RELAY_JWKS_FILE") {
        Some(p) => fs::read_to_string(p)?,
        None => required("RELAY_JWKS")?,
    };
    let origin = required("RUCA_RELAY_CELL_URL")?;
    let role = director::Role::from_env(&origin)?;
    let director_only = matches!(role, director::Role::Director(_));
    ensure!(
        matches!(role, director::Role::Standalone)
            || ruca_env::var_os("RUCA_RELAY_DIRECTOR_PORT").is_none(),
        "managed deployments use a dedicated listener"
    );
    let routes = if let Some(path) = shared_config {
        ensure!(director_only, "Only directors can share PostgreSQL routes");
        let routes = postgres::Routes::load(Path::new(&path), &origin)?;
        routes.connection().await?;
        Some(routes)
    } else {
        None
    };
    let mut cell = Cell::new(
        &dir,
        origin,
        ruca_env::var("RUCA_RELAY_REGION").unwrap_or_else(|_| "us-central1".into()),
        &jwks,
        env::var("RELAY_AUTH_ISSUER").ok(),
        required("RELAY_JWT_AUDIENCE")?,
        &env::var("INGRESS_SECRETS")
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>(),
    )?;
    let inner = Arc::get_mut(&mut cell).unwrap();
    inner.role = role;
    inner.routes = routes;
    cell.state.lock().unwrap().store.record_identity(
        &cell.origin,
        match cell.role {
            director::Role::Standalone => "standalone",
            director::Role::Managed(_) => "managed",
            director::Role::Director(_) => "director",
        },
    )?;
    cell.state
        .lock()
        .unwrap()
        .store
        .select_routes(cell.routes.as_ref().map(|r| r.cluster_id))?;
    let host = env::var("HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let port = env::var("PORT")
        .unwrap_or_else(|_| "8080".into())
        .parse::<u16>()?;
    let listener = TcpListener::bind((host.as_str(), port)).await?;
    let director = match ruca_env::var("RUCA_RELAY_DIRECTOR_PORT") {
        Ok(p) => Some(TcpListener::bind((host.as_str(), p.parse::<u16>()?)).await?),
        Err(_) => None,
    };
    println!(
        "{}",
        json!({"event":"listening","port":listener.local_addr()?.port(),"directorPort":director.as_ref().map(TcpListener::local_addr).transpose()?.map(|a|a.port())})
    );
    let (stop, rx) = watch::channel(());
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            let mut term =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                    .expect("register SIGTERM");
            tokio::select! {_=tokio::signal::ctrl_c()=>{},_=term.recv()=>{}}
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
        drop(stop);
    });
    if let Some(director) = director {
        tokio::try_join!(
            serve(listener, cell.clone(), tls.clone(), false, rx.clone()),
            serve(director, cell, tls, true, rx)
        )?;
    } else {
        serve(listener, cell, tls, director_only, rx).await?
    }
    Ok(())
}
#[cfg(test)]
mod tests;
