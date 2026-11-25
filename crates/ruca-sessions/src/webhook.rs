//! Bounded loopback ingress for provider-signed requests. Only normalized event identifiers enter SQLite.
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    HeaderMap, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use ring::hmac;
use ruca_sessions::{
    Store, Uuid,
    chat::{
        events::{EventTarget, Trigger},
        external::ExternalScope,
    },
};
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    fs::File,
    io::{self, Read},
    net::SocketAddr,
    path::Path,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{net::TcpListener, sync::Semaphore, time::timeout};
use zeroize::Zeroizing;

const MAX_BODY: usize = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(8);
pub type Fault = (StatusCode, &'static str);
pub const BAD: Fault = (StatusCode::BAD_REQUEST, "invalid_payload");
pub const UNSIGNED: Fault = (StatusCode::UNAUTHORIZED, "invalid_signature");
pub const WRONG_SOURCE: Fault = (StatusCode::FORBIDDEN, "wrong_source");

pub fn invalid(s: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, s)
}

pub fn binding(store: &Store, id: Uuid, source: &str, kinds: &[&str]) -> io::Result<Trigger> {
    store
        .chats()?
        .event_trigger(id)?
        .filter(|t| t.source == source && kinds.contains(&t.event.as_str()))
        .ok_or_else(|| {
            invalid(&format!(
                "Choose a saved {source} trigger supported by this receiver"
            ))
        })
}

pub fn one<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let first = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(first)
}

pub fn verify(key: &hmac::Key, bytes: &[u8], signature: Option<&str>) -> Result<(), Fault> {
    let mut tag = [0u8; 32];
    hex::decode_to_slice(signature.ok_or(UNSIGNED)?, &mut tag).map_err(|_| UNSIGNED)?;
    hmac::verify(key, bytes, &tag).map_err(|_| UNSIGNED)
}

pub fn now_ms() -> Result<u64, Fault> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .map_err(|_| (StatusCode::SERVICE_UNAVAILABLE, "clock_unavailable"))
}

pub enum Delivery {
    Status(&'static str),
    Challenge(String),
    Event {
        kind: &'static str,
        key: String,
        subject: String,
        occurred: Option<u64>,
    },
}

pub struct Receiver {
    store: Store,
    route: Route,
}
enum Route {
    Fixed(Uuid, Trigger),
    Default(ExternalScope),
}
fn fault(e: io::Error) -> Fault {
    match e.kind() {
        io::ErrorKind::PermissionDenied => WRONG_SOURCE,
        io::ErrorKind::InvalidInput | io::ErrorKind::NotFound => {
            (StatusCode::CONFLICT, "trigger_unavailable")
        }
        _ => (StatusCode::SERVICE_UNAVAILABLE, "queue_unavailable"),
    }
}
impl Receiver {
    pub fn fixed(store: Store, id: Uuid, binding: Trigger) -> Self {
        Self {
            store,
            route: Route::Fixed(id, binding),
        }
    }
    pub fn external(store: Store, scope: ExternalScope) -> Self {
        Self {
            store,
            route: Route::Default(scope),
        }
    }

    // Provider code calls this only after authenticating the body and checking the configured identity.
    pub fn deliver(
        &self,
        delivery_key: Option<&str>,
        classify: impl FnOnce(&Trigger) -> Result<Delivery, Fault>,
    ) -> Result<Value, Fault> {
        let resolved;
        let (target, binding) = match &self.route {
            Route::Fixed(id, binding) => (EventTarget::Trigger(*id), binding),
            Route::Default(scope) => {
                resolved = self
                    .store
                    .chats()
                    .and_then(|chats| chats.external_binding(scope))
                    .map_err(fault)?;
                (
                    EventTarget::Default {
                        scope,
                        classified_trigger: &resolved.id,
                        delivery_key,
                    },
                    &resolved,
                )
            }
        };
        let delivery = classify(binding)?;
        let (kind, key, subject, occurred) = match delivery {
            Delivery::Status(status) => return Ok(json!({"status":status})),
            Delivery::Challenge(challenge) => return Ok(json!({"challenge":challenge})),
            Delivery::Event {
                kind,
                key,
                subject,
                occurred,
            } => (kind, key, subject, occurred),
        };
        if binding.event != kind
            || binding.subject.as_ref().is_some_and(|s| s != &subject)
            || occurred.is_some_and(|t| t < binding.created_ms)
        {
            return Ok(json!({"status":"ignored"}));
        }
        let receipt = self
            .store
            .chats()
            .and_then(|chats| {
                chats.accept_routed_event(
                    target,
                    &binding.source,
                    kind,
                    &key,
                    Some(&subject),
                    occurred,
                )
            })
            .map_err(fault)?;
        Ok(json!({"status":receipt.status}))
    }
}

fn read_key(path: &Path) -> io::Result<hmac::Key> {
    let f = File::open(path)?;
    if !f.metadata()?.is_file() {
        return Err(invalid("Choose a regular secret file"));
    }
    let mut secret = Zeroizing::new(Vec::new());
    f.take(4097).read_to_end(&mut secret)?;
    if secret.len() > 4096 {
        return Err(invalid("Secret file exceeds 4096 bytes"));
    }
    let bytes = secret
        .strip_suffix(b"\r\n")
        .or_else(|| secret.strip_suffix(b"\n"))
        .unwrap_or(&secret);
    if bytes.is_empty() || bytes.iter().any(|b| matches!(b, b'\r' | b'\n' | 0)) {
        return Err(invalid("Expected a nonempty single-line webhook secret"));
    }
    Ok(hmac::Key::new(hmac::HMAC_SHA256, bytes))
}

type Parse = dyn Fn(&HeaderMap, &[u8]) -> Result<Value, Fault> + Send + Sync;
struct Endpoint {
    route: String,
    max_body: usize,
    parse: Box<Parse>,
}

pub fn serve(
    listen: SocketAddr,
    route: &'static str,
    secret: &Path,
    receiver: Receiver,
    parse: impl Fn(&hmac::Key, &HeaderMap, &[u8], &Receiver) -> Result<Value, Fault>
    + Send
    + Sync
    + 'static,
) -> io::Result<()> {
    if !listen.ip().is_loopback() {
        return Err(invalid("Choose a loopback listen address"));
    }
    let key = read_key(secret)?;
    serve_local(listen, route.to_owned(), MAX_BODY, move |headers, body| {
        parse(&key, headers, body, &receiver)
    })
}

pub fn serve_local(
    listen: SocketAddr,
    route: String,
    max_body: usize,
    parse: impl Fn(&HeaderMap, &[u8]) -> Result<Value, Fault> + Send + Sync + 'static,
) -> io::Result<()> {
    if !listen.ip().is_loopback() {
        return Err(invalid("Choose a loopback listen address"));
    }
    let hook = Arc::new(Endpoint {
        route,
        max_body,
        parse: Box::new(parse),
    });
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let server = TcpListener::bind(listen).await?;
            println!(
                "{}",
                json!({"listening":format!("http://{}{}",server.local_addr()?,hook.route)})
            );
            let slots = Arc::new(Semaphore::new(16));
            loop {
                let permit = slots
                    .clone()
                    .acquire_owned()
                    .await
                    .map_err(io::Error::other)?;
                let (socket, _) = server.accept().await?;
                let handler = hook.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let conn = http1::Builder::new()
                        .max_buf_size(16 * 1024)
                        .max_headers(48)
                        .keep_alive(false)
                        .timer(TokioTimer::new())
                        .header_read_timeout(TIMEOUT)
                        .serve_connection(
                            TokioIo::new(socket),
                            service_fn(move |req| {
                                let h = handler.clone();
                                async move {
                                    let (code, value) = match handle(req, h).await {
                                        Ok(value) => (StatusCode::OK, value),
                                        Err((code, status)) => (code, json!({"status":status})),
                                    };
                                    Ok::<_, Infallible>(
                                        Response::builder()
                                            .status(code)
                                            .header("content-type", "application/json")
                                            .body(Full::new(Bytes::from(value.to_string())))
                                            .unwrap(),
                                    )
                                }
                            }),
                        );
                    let _ = timeout(Duration::from_secs(16), conn).await;
                });
            }
        })
}

async fn handle(req: Request<Incoming>, hook: Arc<Endpoint>) -> Result<Value, Fault> {
    if req
        .uri()
        .path_and_query()
        .is_none_or(|p| p.as_str() != hook.route)
    {
        return Err((StatusCode::NOT_FOUND, "unknown_path"));
    }
    if req.method() != hyper::Method::POST {
        return Err((StatusCode::METHOD_NOT_ALLOWED, "expected_post"));
    }
    if !one(req.headers(), "content-type")
        .and_then(|s| s.split(';').next())
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("application/json"))
    {
        return Err((StatusCode::UNSUPPORTED_MEDIA_TYPE, "expected_json"));
    }
    let (parts, body) = req.into_parts();
    let body = timeout(TIMEOUT, Limited::new(body, hook.max_body).collect())
        .await
        .map_err(|_| (StatusCode::REQUEST_TIMEOUT, "body_timeout"))?
        .map_err(|_| (StatusCode::PAYLOAD_TOO_LARGE, "invalid_or_large_body"))?
        .to_bytes();
    tokio::task::spawn_blocking(move || (hook.parse)(&parts.headers, &body))
        .await
        .map_err(|_| (StatusCode::SERVICE_UNAVAILABLE, "queue_unavailable"))?
}
