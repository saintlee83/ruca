use std::{
    collections::BTreeMap,
    net::IpAddr,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use http_body_util::{BodyExt, Full, combinators::BoxBody};
use hyper::{
    HeaderMap, Request, Response, StatusCode, Uri,
    body::{Bytes, Incoming},
    header::{CONNECTION, HOST, HeaderName, HeaderValue, UPGRADE},
    upgrade::OnUpgrade,
};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::{TokioExecutor, TokioIo, TokioTimer},
};
use ring::hmac;
use serde::Serialize;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    time::{Instant, sleep_until, timeout},
};

use crate::config::Config;
pub type Body = BoxBody<Bytes, hyper::Error>;
pub type Reply = Response<Body>;

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    pub draining: bool,
    pub tunnels: u64,
    opened: u64,
    upstream_errors: u64,
    upgrades: BTreeMap<String, u64>,
    requests: u64,
}

pub struct Proxy {
    pub config: Config,
    client: Client<HttpsConnector<HttpConnector>, Incoming>,
    pub stats: Mutex<Stats>,
    pub closed: tokio::sync::Notify,
}

pub fn reply(status: StatusCode, body: impl Into<Bytes>) -> Reply {
    Response::builder()
        .status(status)
        .body(
            Full::new(body.into())
                .map_err(|never| match never {})
                .boxed(),
        )
        .unwrap()
}

pub fn signed_header(name: &str, origin: &str, ip: IpAddr, now: u64, key: &hmac::Key) -> String {
    let signed = format!("v1 {name} {origin} {} {now}", ip.to_canonical());
    let mac = hmac::sign(key, signed.as_bytes());
    format!("{signed} {}", URL_SAFE_NO_PAD.encode(mac))
}

fn routed(raw: &str) -> bool {
    if raw == "/health" {
        return true;
    }
    if !raw.starts_with("/v1/") {
        return false;
    }
    // The edge URL parser normalizes dot segments and backslashes before dispatch.
    let path = raw.split('?').next().unwrap_or(raw).to_ascii_lowercase();
    !path.contains('\\')
        && !path.contains("%2f")
        && !path.contains("%5c")
        && !path
            .split('/')
            .any(|part| matches!(part, "." | ".." | "%2e" | ".%2e" | "%2e." | "%2e%2e"))
}

fn route_label(path: &str) -> &'static str {
    for (prefix, label) in [
        ("/v1/host/control", "control"),
        ("/v1/connect", "connect"),
        ("/v1/host/data", "data"),
    ] {
        if path.starts_with(prefix) {
            return label;
        }
    }
    "other"
}

fn connection_tokens(headers: &HeaderMap) -> Vec<HeaderName> {
    headers
        .get_all(CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|v| HeaderName::from_bytes(v.trim().as_bytes()).ok())
        .collect()
}

fn sanitize(headers: &mut HeaderMap, inbound: bool) {
    for name in connection_tokens(headers) {
        headers.remove(name);
    }
    for key in [
        "connection",
        "keep-alive",
        "proxy-connection",
        "proxy-authorization",
        "proxy-authenticate",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
    ] {
        headers.remove(key);
    }
    if inbound {
        let names: Vec<_> = headers
            .keys()
            .filter(|key| {
                let key = key.as_str();
                matches!(key, "host" | "forwarded" | "x-real-ip" | "true-client-ip")
                    || ["x-orca-ingress", "x-edge-", "cf-", "x-forwarded-"]
                        .iter()
                        .any(|prefix| key.starts_with(prefix))
            })
            .cloned()
            .collect();
        for key in names {
            headers.remove(key);
        }
    }
}

fn websocket(headers: &HeaderMap) -> bool {
    headers
        .get(UPGRADE)
        .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"websocket"))
        && connection_tokens(headers).contains(&UPGRADE)
}

fn set_upgrade(headers: &mut HeaderMap) {
    headers.insert(CONNECTION, HeaderValue::from_static("upgrade"));
    headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
}

struct Tunnel(Arc<Proxy>);

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.0.stats.lock().unwrap().tunnels -= 1;
        self.0.closed.notify_one();
    }
}

impl Proxy {
    pub fn new(config: Config) -> anyhow::Result<Arc<Self>> {
        let mut tcp = HttpConnector::new();
        tcp.enforce_http(false);
        tcp.set_keepalive(Some(Duration::from_secs(30)));
        tcp.set_nodelay(true);
        let connector = HttpsConnectorBuilder::new()
            .with_tls_config(config.client_tls()?)
            .https_only()
            .enable_http1()
            .wrap_connector(tcp);
        let client = Client::builder(TokioExecutor::new())
            .pool_timer(TokioTimer::new())
            .pool_idle_timeout(Duration::from_secs(60))
            .build(connector);
        Ok(Arc::new(Self {
            config,
            client,
            stats: Mutex::default(),
            closed: Default::default(),
        }))
    }

    pub fn health(&self, uri: &Uri) -> Reply {
        let stats = self.stats.lock().unwrap();
        if uri.path_and_query().is_some_and(|p| p.as_str() == "/stats") {
            let mut response = reply(StatusCode::OK, serde_json::to_vec(&*stats).unwrap());
            response.headers_mut().insert(
                hyper::header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            response
        } else {
            reply(
                if stats.draining {
                    StatusCode::SERVICE_UNAVAILABLE
                } else {
                    StatusCode::OK
                },
                "",
            )
        }
    }

    pub async fn forward(self: Arc<Self>, mut req: Request<Incoming>, ip: IpAddr) -> Reply {
        let Some(raw) = req.uri().path_and_query() else {
            return reply(StatusCode::NOT_FOUND, "");
        };
        if req.uri().authority().is_some() || !routed(raw.as_str()) {
            return reply(StatusCode::NOT_FOUND, "");
        }
        let kind = route_label(raw.as_str());
        let Ok(target) = format!("{}{raw}", self.config.upstream).parse::<Uri>() else {
            return reply(StatusCode::BAD_REQUEST, "");
        };
        let upgrading = websocket(req.headers());
        if req.headers().contains_key(UPGRADE) && !upgrading {
            return reply(StatusCode::BAD_REQUEST, "");
        }
        let guard = {
            let mut stats = self.stats.lock().unwrap();
            if upgrading {
                if stats.draining {
                    return reply(StatusCode::SERVICE_UNAVAILABLE, "");
                }
                stats.tunnels += 1;
                stats.opened += 1;
                Some(Tunnel(self.clone()))
            } else {
                stats.requests += 1;
                None
            }
        };
        let downstream = upgrading.then(|| hyper::upgrade::on(&mut req));
        sanitize(req.headers_mut(), true);
        if upgrading {
            set_upgrade(req.headers_mut());
        }
        req.headers_mut().insert(
            HOST,
            HeaderValue::from_str(target.authority().unwrap().as_str()).unwrap(),
        );
        let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH) else {
            return reply(StatusCode::INTERNAL_SERVER_ERROR, "");
        };
        let claim = signed_header(
            &self.config.name,
            &self.config.origin,
            ip,
            now.as_secs(),
            &self.config.secret,
        );
        req.headers_mut()
            .insert("x-orca-ingress", HeaderValue::from_str(&claim).unwrap());
        *req.uri_mut() = target;
        let pending = self.client.request(req);
        let response = if upgrading {
            timeout(self.config.idle, pending)
                .await
                .ok()
                .and_then(Result::ok)
        } else {
            pending.await.ok()
        };
        let Some(mut response) = response else {
            self.stats.lock().unwrap().upstream_errors += 1;
            return reply(StatusCode::BAD_GATEWAY, "");
        };
        if let (Some(guard), Some(downstream)) = (guard, downstream) {
            *self
                .stats
                .lock()
                .unwrap()
                .upgrades
                .entry(format!("{kind}:{}", response.status().as_u16()))
                .or_default() += 1;
            if response.status() == StatusCode::SWITCHING_PROTOCOLS {
                if !websocket(response.headers()) {
                    return reply(StatusCode::BAD_GATEWAY, "");
                }
                let upstream = hyper::upgrade::on(&mut response);
                let idle = self.config.idle;
                tokio::spawn(async move {
                    let _keep_count = guard;
                    tunnel(downstream, upstream, idle).await;
                });
                sanitize(response.headers_mut(), false);
                set_upgrade(response.headers_mut());
                return response.map(BodyExt::boxed);
            }
        }
        if response.status() == StatusCode::SWITCHING_PROTOCOLS {
            return reply(StatusCode::BAD_GATEWAY, "");
        }
        sanitize(response.headers_mut(), false);
        response.map(BodyExt::boxed)
    }
}

async fn tunnel(down: OnUpgrade, up: OnUpgrade, idle: Duration) {
    let Ok(Ok((down, up))) = timeout(idle, async { tokio::try_join!(down, up) }).await else {
        return;
    };
    let (client_r, client_w) = tokio::io::split(TokioIo::new(down));
    let (edge_r, edge_w) = tokio::io::split(TokioIo::new(up));
    let (activity, latest) = tokio::sync::watch::channel(Instant::now());
    let transfer = async {
        tokio::try_join!(
            pipe(client_r, edge_w, &activity),
            pipe(edge_r, client_w, &activity)
        )
    };
    let idle_timer = async {
        loop {
            let deadline = *latest.borrow() + idle;
            sleep_until(deadline).await;
            if latest.borrow().elapsed() >= idle {
                break;
            }
        }
    };
    tokio::select! { _ = transfer => (), _ = idle_timer => () }
}

async fn pipe(
    mut reader: impl AsyncRead + Unpin,
    mut writer: impl AsyncWrite + Unpin,
    activity: &tokio::sync::watch::Sender<Instant>,
) -> std::io::Result<()> {
    let mut buf = [0; 16384];
    loop {
        let n = reader.read(&mut buf).await?;
        if n == 0 {
            return writer.shutdown().await;
        }
        activity.send_replace(Instant::now());
        writer.write_all(&buf[..n]).await?;
        writer.flush().await?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signs_the_upstream_webcrypto_vector() {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &[b's'; 40]);
        assert_eq!(
            signed_header(
                "cn",
                "https://cn.relay.example",
                "::ffff:127.0.0.1".parse().unwrap(),
                1700000000,
                &key
            ),
            "v1 cn https://cn.relay.example 127.0.0.1 1700000000 QWu6oGbs82zZW_pWi187zkzzcRysbzoITIKNbFSVArA"
        );
    }
}
