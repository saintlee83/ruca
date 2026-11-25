mod db;
mod fcm_auth;
mod provider;
use anyhow::{Result, ensure};
use db::Store;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use provider::Providers;
use ruca_push_contract::limits::*;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    convert::Infallible,
    env, fmt,
    net::IpAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    net::TcpListener,
    sync::{Notify, Semaphore},
    task::JoinSet,
    time::{interval, timeout},
};
use url::Url;

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Debug)]
struct Failure(u16, &'static str);
impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(self.1)
    }
}
impl std::error::Error for Failure {}

#[derive(Default)]
struct Quotas {
    minute: u64,
    counts: HashMap<(&'static str, String), u32>,
}

struct Gateway {
    db: Store,
    providers: Providers,
    origin: String,
    validate: bool,
    quotas: Mutex<Quotas>,
    wake: Notify,
}
impl Gateway {
    fn allow(&self, scope: &'static str, key: &str, limit: u32) -> Result<()> {
        self.check_quota(scope, key, limit, true)
    }

    fn check_quota(&self, scope: &'static str, key: &str, limit: u32, charge: bool) -> Result<()> {
        let mut quotas = self.quotas.lock().unwrap();
        let minute = now() / 60_000;
        if quotas.minute != minute {
            quotas.minute = minute;
            quotas.counts.clear();
        }
        let key = (scope, key.to_owned());
        if quotas.counts.get(&key).copied().unwrap_or(0) >= limit
            || (quotas.counts.len() >= 32768 && !quotas.counts.contains_key(&key))
        {
            return Err(Failure(429, "rate_limited").into());
        }
        if charge {
            *quotas.counts.entry(key).or_default() += 1;
        }
        Ok(())
    }

    async fn handle(self: Arc<Self>, req: Request<Incoming>, ip: IpAddr) -> Result<(u16, Value)> {
        let path = req.uri().path().to_owned();
        let method = req.method().clone();
        let ip = ip.to_canonical().to_string();
        if method == Method::GET && path == "/health" {
            return Ok((
                200,
                json!({"ok":true,"pushProtocol":1,"deliveryProtocol":2,"mode":if self.validate{"validation"}else{"active"}}),
            ));
        }
        if method == Method::GET && path == "/ready" {
            self.allow("unauth", &ip, UNAUTHENTICATED_REQUESTS_PER_MINUTE_PER_IP)?;
            return if self.db.ready() {
                Ok((200, json!({"ok":true})))
            } else {
                Err(Failure(503, "dependency_unavailable").into())
            };
        }
        if self.validate {
            return Err(Failure(503, "validation_only").into());
        }
        let host = match path.as_str() {
            "/v1/host/challenge" | "/v1/host/session" if method == Method::POST => {
                self.allow("unauth", &ip, UNAUTHENTICATED_REQUESTS_PER_MINUTE_PER_IP)?;
                None
            }
            p if p == "/v1/send" || p == "/v1/devices" || p.starts_with("/v1/devices/") => {
                self.allow("client", &ip, AUTHENTICATED_REQUESTS_PER_MINUTE_PER_IP)?;
                let token = req
                    .headers()
                    .get("authorization")
                    .and_then(|s| s.to_str().ok())
                    .and_then(|s| s.split_once(' '))
                    .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
                    .map_or("", |(_, s)| s.trim());
                self.check_quota(
                    "invalid",
                    &ip,
                    UNAUTHENTICATED_REQUESTS_PER_MINUTE_PER_IP,
                    false,
                )?;
                let result = self.db.authenticate(token);
                if result.is_err() {
                    self.allow("invalid", &ip, UNAUTHENTICATED_REQUESTS_PER_MINUTE_PER_IP)?;
                }
                let host = result?;
                self.allow("host", &host, AUTHENTICATED_REQUESTS_PER_MINUTE_PER_HOST)?;
                Some(host)
            }
            _ => return Err(Failure(404, "not_found").into()),
        };
        let host = host.as_deref().unwrap_or("");
        if method == Method::GET && path == "/v1/devices" {
            return Ok((200, self.db.list(host)?));
        }
        if method == Method::DELETE
            && let Some(id) = path.strip_prefix("/v1/devices/")
            && !id.is_empty()
            && !id.contains('/')
        {
            self.db.delete(host, id)?;
            self.wake.notify_one();
            return Ok((204, Value::Null));
        }
        if method != Method::POST {
            return Err(Failure(404, "not_found").into());
        }
        let body = timeout(
            Duration::from_secs(15),
            Limited::new(req.into_body(), MAX_HTTP_BODY_BYTES).collect(),
        )
        .await
        .map_err(|_| Failure(408, "request_timeout"))?
        .map_err(|_| Failure(413, "request_too_large"))?
        .to_bytes();
        fn parse<T: serde::de::DeserializeOwned>(b: &[u8]) -> Result<T> {
            Ok(serde_json::from_slice(b).map_err(|_| Failure(400, "invalid_request"))?)
        }
        let res = match path.as_str() {
            "/v1/host/challenge" => self.db.challenge(&self.origin, parse(&body)?)?,
            "/v1/host/session" => self.db.session(parse(&body)?)?,
            "/v1/devices" => self.db.register(host, parse(&body)?)?,
            "/v1/send" => {
                let results = self.db.enqueue(host, parse(&body)?)?;
                self.wake.notify_one();
                results
            }
            _ => return Err(Failure(404, "not_found").into()),
        };
        Ok((200, res))
    }

    async fn worker(self: Arc<Self>, mut shutdown: tokio::sync::watch::Receiver<bool>) {
        let mut sweep = interval(Duration::from_secs(30));
        loop {
            tokio::select! {
                _ = shutdown.changed() => return,
                _=sweep.tick()=>{if self.db.prune().is_err(){eprintln!("push database maintenance failed")}},
                _=self.wake.notified()=>(),
                _=tokio::time::sleep(Duration::from_secs(1))=>()
            }
            for _ in 0..64 {
                if *shutdown.borrow() {
                    return;
                }
                let job = match self.db.next() {
                    Ok(Some(job)) => job,
                    Ok(None) => break,
                    Err(_) => {
                        eprintln!("push queue read failed");
                        break;
                    }
                };
                let result = self.providers.send(&job).await;
                if self.db.finish(&job, result).is_err() {
                    eprintln!("push queue update failed");
                    break;
                }
            }
        }
    }
}

async fn serve(
    listener: TcpListener,
    gateway: Arc<Gateway>,
    stop: impl Future<Output = ()>,
) -> Result<()> {
    let connections = Arc::new(Semaphore::new(256));
    let mut tasks = JoinSet::new();
    tokio::pin!(stop);
    let (shutdown, stopping) = tokio::sync::watch::channel(false);
    let worker =
        (!gateway.validate).then(|| tokio::spawn(gateway.clone().worker(stopping.clone())));
    loop {
        let (stream, peer) = tokio::select! {
            _ = &mut stop => break,
            Some(_) = tasks.join_next(), if !tasks.is_empty() => continue,
            accepted = listener.accept() => accepted?,
        };
        let Ok(permit) = connections.clone().try_acquire_owned() else {
            continue;
        };
        let gateway = gateway.clone();
        let mut stopping = stopping.clone();
        tasks.spawn(async move {
            let _permit = permit;
            let service = service_fn(move |req| {
                let gateway = gateway.clone();
                async move {
                    let (status, data) = gateway.handle(req, peer.ip()).await.unwrap_or_else(|e| {
                        match e.downcast_ref::<Failure>() {
                            Some(Failure(code, msg)) => (*code, json!({"error":msg})),
                            None => {
                                eprintln!("push request failed");
                                (500, json!({"error":"internal"}))
                            }
                        }
                    });
                    let bytes = if status == 204 {
                        Vec::new()
                    } else {
                        serde_json::to_vec(&data).unwrap()
                    };
                    let reply = Response::builder()
                        .status(StatusCode::from_u16(status).unwrap())
                        .header("content-type", "application/json")
                        .body(Full::new(Bytes::from(bytes)))
                        .unwrap();
                    Ok::<_, Infallible>(reply)
                }
            });
            let conn = http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(Duration::from_secs(15))
                .max_buf_size(16 * 1024)
                .serve_connection(TokioIo::new(stream), service);
            tokio::pin!(conn);
            tokio::select! {
                _ = &mut conn => (),
                _ = stopping.changed() => {conn.as_mut().graceful_shutdown(); let _=conn.await;}
            }
        });
    }
    drop(listener);
    shutdown.send_replace(true);
    if timeout(Duration::from_secs(20), async {
        while tasks.join_next().await.is_some() {}
    })
    .await
    .is_err()
    {
        tasks.abort_all();
    }
    if let Some(mut worker) = worker
        && timeout(Duration::from_secs(25), &mut worker).await.is_err()
    {
        worker.abort();
        let _ = worker.await;
    }
    Ok(())
}

pub async fn run() -> Result<()> {
    let origin = ruca_env::var("RUCA_PUSH_PUBLIC_URL")?;
    let url = Url::parse(&origin)?;
    ensure!(
        url.origin().ascii_serialization() == origin
            && (url.scheme() == "https"
                || (url.scheme() == "http"
                    && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))),
        "RUCA_PUSH_PUBLIC_URL must be a canonical HTTPS origin or HTTP loopback origin"
    );
    let validate = match ruca_env::var("RUCA_PUSH_MODE").as_deref() {
        Ok("validation") => true,
        Ok("active") | Err(_) => false,
        _ => anyhow::bail!("Invalid RUCA_PUSH_MODE"),
    };
    ensure!(
        ruca_env::var("RUCA_PUSH_DATABASE_URL")
            .unwrap_or_default()
            .is_empty(),
        "This gateway uses a local SQLite data directory"
    );
    let providers = Providers::read()?;
    ensure!(
        validate || providers.active(),
        "Configure APNs credentials or RUCA_PUSH_FCM_PROJECT_ID for active delivery"
    );
    let data = ruca_env::var_os("RUCA_PUSH_DATA_DIR")
        .map_or_else(|| PathBuf::from("data/push-rust"), PathBuf::from);
    let gateway = Arc::new(Gateway {
        db: Store::open(&data)?,
        providers,
        origin,
        validate,
        quotas: Mutex::default(),
        wake: Notify::new(),
    });
    let host = env::var("HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let port: u16 = env::var("PORT").unwrap_or_else(|_| "8080".into()).parse()?;
    let listener = TcpListener::bind((host.as_str(), port)).await?;
    println!(
        "{}",
        json!({"event":"listening","port":listener.local_addr()?.port()})
    );
    #[cfg(unix)]
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let stop = async {
        #[cfg(unix)]
        tokio::select! {_=term.recv()=>(),_=tokio::signal::ctrl_c()=>()}
        #[cfg(not(unix))]
        let _ = tokio::signal::ctrl_c().await;
    };
    serve(listener, gateway, stop).await
}

#[cfg(test)]
mod tests;
