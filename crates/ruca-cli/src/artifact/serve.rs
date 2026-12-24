use http_body_util::Full;
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use pulldown_cmark::{Event, Options, Parser, html};
use ruca_artifacts::{Artifacts, PublicDocument, PublicOrigin};
use ruca_workspace::{Project, Store};
use serde_json::json;
use std::{
    convert::Infallible,
    io::{self, Write},
    net::SocketAddr,
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio::sync::Semaphore;

pub(super) struct Scope {
    pub store: Store,
    pub project: Project,
    pub path: PathBuf,
    pub db: Artifacts,
    pub registration: String,
}
impl Scope {
    fn active(&self) -> io::Result<bool> {
        Ok(self.db.directory_is_current(&self.path)?
            && self
                .store
                .repo_settings_grant_active(&self.project, &self.registration)?
            && self
                .store
                .workspaces(&self.project, false)?
                .iter()
                .any(|w| w.path == self.path))
    }
}
struct Output(Vec<u8>);
impl Write for Output {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if self.0.len().saturating_add(b.len()) > 32 * 1024 * 1024 {
            return Err(io::Error::other("Rendered artifact exceeds 32 MiB"));
        }
        self.0.extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn render(doc: PublicDocument) -> io::Result<Vec<u8>> {
    if doc.content_type == "text/html" {
        return Ok(doc.body);
    }
    if doc.content_type != "text/markdown" {
        return Err(io::Error::other("Unknown artifact content type"));
    }
    let text = std::str::from_utf8(&doc.body).map_err(io::Error::other)?;
    let mut out=Output(b"<!doctype html><meta charset=utf-8><meta name=viewport content='width=device-width, initial-scale=1'><main>".to_vec());
    let events = Parser::new_ext(
        text,
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS,
    )
    .map(|e| match e {
        Event::Html(text) | Event::InlineHtml(text) => Event::Text(text),
        e => e,
    });
    html::write_html_io(&mut out, events)?;
    out.write_all(b"</main>")?;
    Ok(out.0)
}

type Reply = Response<Full<Bytes>>;
fn response(status: StatusCode, bytes: Vec<u8>, head: bool) -> Reply {
    let mut builder=Response::builder().status(status)
        .header("content-type","text/html; charset=utf-8")
        .header("content-length",bytes.len())
        .header("cache-control","no-store")
        .header("referrer-policy","no-referrer")
        .header("x-content-type-options","nosniff")
        .header("x-robots-tag","noindex, nofollow")
        .header("cross-origin-resource-policy","same-origin")
        .header("content-security-policy","sandbox; default-src 'none'; img-src data:; style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'; frame-ancestors 'none'");
    if status == StatusCode::METHOD_NOT_ALLOWED {
        builder = builder.header("allow", "GET, HEAD");
    }
    builder
        .body(Full::new(if head {
            Bytes::new()
        } else {
            Bytes::from(bytes)
        }))
        .unwrap()
}

struct Server {
    scope: Scope,
    origin: PublicOrigin,
    renders: Arc<Semaphore>,
}
impl Server {
    async fn get(self: Arc<Self>, r: Request<Incoming>) -> Result<Reply, Infallible> {
        let head = r.method() == Method::HEAD;
        let empty = |s| response(s, Vec::new(), head);
        let host = r.headers().get_all("host");
        if host.iter().count() != 1
            || !host
                .iter()
                .next()
                .and_then(|h| h.to_str().ok())
                .is_some_and(|h| self.origin.matches_authority(h))
        {
            return Ok(empty(StatusCode::NOT_FOUND));
        }
        if !(head || r.method() == Method::GET) {
            return Ok(empty(StatusCode::METHOD_NOT_ALLOWED));
        }
        let Some(token) = r.uri().path().strip_prefix("/a/").filter(|s| {
            s.len() == 36 && r.uri().query().is_none() && r.uri().authority().is_none()
        }) else {
            return Ok(empty(StatusCode::NOT_FOUND));
        };
        let token = token.to_owned();
        let Ok(permit) = self.renders.clone().try_acquire_owned() else {
            return Ok(empty(StatusCode::SERVICE_UNAVAILABLE));
        };
        let data = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            self.scope
                .db
                .public_document(&token, &self.origin, &self.scope.registration, || {
                    self.scope.active()
                })?
                .map(render)
                .transpose()
        })
        .await;
        Ok(match data {
            Ok(Ok(Some(b))) => response(StatusCode::OK, b, head),
            _ => empty(StatusCode::NOT_FOUND),
        })
    }
}

pub(super) fn run(
    scope: Scope,
    listen: SocketAddr,
    origin: Option<&str>,
    as_json: bool,
) -> io::Result<()> {
    if !listen.ip().is_loopback() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Bind the artifact server to loopback and use a dedicated HTTPS reverse proxy for external access",
        ));
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(4)
        .build()?
        .block_on(async {
            let socket = tokio::net::TcpListener::bind(listen).await?;
            let local = socket.local_addr()?;
            let origin = PublicOrigin::parse(origin.unwrap_or(&format!("http://{local}")))?;
            let data = json!({"listen":local,"origin":origin.as_str()});
            super::super::print(
                as_json,
                "server",
                &data,
                [format!("Serving artifacts at {}", origin.as_str())],
            )?;
            super::super::stdout().flush()?;
            let server = Arc::new(Server {
                scope,
                origin,
                renders: Arc::new(Semaphore::new(4)),
            });
            let connections = Arc::new(Semaphore::new(16));
            loop {
                let permit = connections
                    .clone()
                    .acquire_owned()
                    .await
                    .map_err(io::Error::other)?;
                let (stream, _) = socket.accept().await?;
                let server = server.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let mut builder = http1::Builder::new();
                    builder
                        .keep_alive(false)
                        .max_headers(24)
                        .max_buf_size(16 * 1024);
                    let conn = builder.serve_connection(
                        TokioIo::new(stream),
                        service_fn(move |r| server.clone().get(r)),
                    );
                    let _ = tokio::time::timeout(Duration::from_secs(20), conn).await;
                });
            }
        })
}
