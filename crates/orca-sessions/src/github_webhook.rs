//! Local GitHub webhook receiver. Delivery bytes authenticate the event and determine its replay key.
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Request, Response, StatusCode,
    body::{Bytes, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use orca_sessions::{Store, Uuid};
use ring::{digest, hmac};
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    fs::File,
    io::{self, Read},
    net::SocketAddr,
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio::{net::TcpListener, sync::Semaphore, time::timeout};
use zeroize::Zeroizing;

const MAX_BODY: usize = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(8);
const SUPPORTED: &[&str] = &[
    "issue_opened",
    "issue_closed",
    "assigned",
    "labeled",
    "pr_opened",
    "pr_pushed",
    "pr_merged",
    "pr_closed",
    "pr_ready",
    "review_requested",
    "review",
    "review_comment",
    "comment",
];

#[derive(clap::Args)]
pub struct Args {
    /// Loopback HTTP address behind the owner's TLS proxy.
    #[arg(long, default_value = "127.0.0.1:8787")]
    listen: SocketAddr,
    #[arg(long)]
    trigger: Uuid,
    /// Immutable numeric ID of the repository that owns this webhook.
    #[arg(long, value_parser=clap::value_parser!(u64).range(1..))]
    repository_id: u64,
    /// GitHub webhook secret. One optional final newline is removed.
    #[arg(long)]
    secret_file: PathBuf,
}
struct Hook {
    key: hmac::Key,
    store: Store,
    trigger: Uuid,
    repository: u64,
    kind: String,
    subject: Option<String>,
}
fn invalid(s: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, s)
}

pub fn run(store: Store, args: Args) -> io::Result<()> {
    if !args.listen.ip().is_loopback() {
        return Err(invalid("Choose a loopback listen address"));
    }
    let id = args.trigger.to_string();
    let binding = store
        .chats()?
        .event_triggers(None)?
        .into_iter()
        .find(|t| t.id == id && t.source == "github" && SUPPORTED.contains(&t.event.as_str()))
        .ok_or_else(|| {
            invalid("Choose a saved GitHub issue, pull request, comment or review trigger")
        })?;
    let f = File::open(args.secret_file)?;
    if !f.metadata()?.is_file() {
        return Err(invalid("Choose a regular secret file"));
    }
    let mut secret = Zeroizing::new(Vec::new());
    f.take(4097).read_to_end(&mut secret)?;
    if secret.len() > 4096 {
        return Err(invalid("Secret file exceeds 4096 bytes"));
    }
    let key = secret
        .strip_suffix(b"\r\n")
        .or_else(|| secret.strip_suffix(b"\n"))
        .unwrap_or(&secret);
    if key.is_empty() || key.iter().any(|b| matches!(b, b'\r' | b'\n' | 0)) {
        return Err(invalid("Expected a nonempty single-line webhook secret"));
    }
    let hook = Arc::new(Hook {
        key: hmac::Key::new(hmac::HMAC_SHA256, key),
        store,
        trigger: args.trigger,
        kind: binding.event,
        subject: binding.subject,
        repository: args.repository_id,
    });
    drop(secret);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let server = TcpListener::bind(args.listen).await?;
            println!(
                "{}",
                json!({"listening":format!("http://{}/github",server.local_addr()?)})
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
                                let handler = handler.clone();
                                async move {
                                    let (code, body) = match handle(req, handler).await {
                                        Ok(status) => (StatusCode::OK, status),
                                        Err((code, status)) => (code, status),
                                    };
                                    Ok::<_, Infallible>(
                                        Response::builder()
                                            .status(code)
                                            .header("content-type", "application/json")
                                            .body(Full::new(Bytes::from(
                                                json!({"status":body}).to_string(),
                                            )))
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

type Fault = (StatusCode, &'static str);
const BAD: Fault = (StatusCode::BAD_REQUEST, "invalid_payload");
const UNSIGNED: Fault = (StatusCode::UNAUTHORIZED, "invalid_signature");

async fn handle(req: Request<Incoming>, hook: Arc<Hook>) -> Result<&'static str, Fault> {
    if req
        .uri()
        .path_and_query()
        .is_none_or(|p| p.as_str() != "/github")
    {
        return Err((StatusCode::NOT_FOUND, "unknown_path"));
    }
    if req.method() != hyper::Method::POST {
        return Err((StatusCode::METHOD_NOT_ALLOWED, "expected_post"));
    }
    let one = |name| {
        let mut values = req.headers().get_all(name).iter();
        let first = values.next()?.to_str().ok()?;
        values.next().is_none().then_some(first)
    };
    if !one("content-type")
        .and_then(|s| s.split(';').next())
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("application/json"))
    {
        return Err((StatusCode::UNSUPPORTED_MEDIA_TYPE, "expected_json"));
    }
    let mut signature = [0u8; 32];
    hex::decode_to_slice(
        one("x-hub-signature-256")
            .and_then(|s| s.strip_prefix("sha256="))
            .ok_or(UNSIGNED)?,
        &mut signature,
    )
    .map_err(|_| UNSIGNED)?;
    let event = one("x-github-event").ok_or(BAD)?.to_owned();
    let body = timeout(TIMEOUT, Limited::new(req.into_body(), MAX_BODY).collect())
        .await
        .map_err(|_| (StatusCode::REQUEST_TIMEOUT, "body_timeout"))?
        .map_err(|_| (StatusCode::PAYLOAD_TOO_LARGE, "invalid_or_large_body"))?
        .to_bytes();
    hmac::verify(&hook.key, &body, &signature).map_err(|_| UNSIGNED)?;
    let payload: Value = serde_json::from_slice(&body).map_err(|_| BAD)?;
    let repo = &payload["repository"];
    if repo["id"].as_u64() != Some(hook.repository) {
        return Err((StatusCode::FORBIDDEN, "wrong_repository"));
    }
    if event == "ping" && payload["zen"].is_string() && payload["hook"].is_object() {
        return Ok("pong");
    }
    let Some((kind, number)) = classify(&event, &payload)? else {
        return Ok("ignored");
    };
    let name = repo["full_name"].as_str().ok_or(BAD)?;
    let (owner, repository) = name.split_once('/').ok_or(BAD)?;
    if [owner, repository].iter().any(|part| {
        part.is_empty()
            || !part
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
    }) {
        return Err(BAD);
    }
    let subject = format!("{name}#{number}");
    if kind != hook.kind || hook.subject.as_ref().is_some_and(|s| s != &subject) {
        return Ok("ignored");
    }
    // GitHub signs only the body. Unsigned delivery IDs and event headers never contribute to replay keys.
    let key = hex::encode(digest::digest(&digest::SHA256, &body));
    tokio::task::spawn_blocking(move || {
        hook.store
            .chats()?
            .accept_event(hook.trigger, "github", kind, &key, Some(&subject), None)
            .map(|r| r.status)
    })
    .await
    .map_err(|_| (StatusCode::SERVICE_UNAVAILABLE, "queue_unavailable"))?
    .map_err(|e| match e.kind() {
        io::ErrorKind::InvalidInput | io::ErrorKind::NotFound => {
            (StatusCode::CONFLICT, "trigger_unavailable")
        }
        _ => (StatusCode::SERVICE_UNAVAILABLE, "queue_unavailable"),
    })
}

fn positive(v: &Value) -> Result<u64, Fault> {
    v.as_u64().filter(|n| *n > 0).ok_or(BAD)
}

fn classify(event: &str, p: &Value) -> Result<Option<(&'static str, u64)>, Fault> {
    if !matches!(
        event,
        "issues"
            | "pull_request"
            | "issue_comment"
            | "pull_request_review"
            | "pull_request_review_comment"
    ) {
        return Ok(None);
    }
    // Derive the family from signed top-level objects. An unsigned event header cannot recast the payload.
    let issue = p.get("issue").is_some_and(Value::is_object);
    let pr = p.get("pull_request").is_some_and(Value::is_object);
    if issue == pr {
        return Err(BAD);
    }
    let target = if issue {
        &p["issue"]
    } else {
        &p["pull_request"]
    };
    let number = positive(&target["number"])?;
    positive(&target["id"])?;
    let comment = p.get("comment").is_some_and(Value::is_object);
    let review = p.get("review").is_some_and(Value::is_object);
    let family = match (issue, comment, review) {
        (true, false, false) => "issues",
        (true, true, false) => "issue_comment",
        (false, false, false) => "pull_request",
        (false, true, false) => "pull_request_review_comment",
        (false, false, true) => "pull_request_review",
        _ => return Err(BAD),
    };
    if family != event {
        return Err(BAD);
    }
    if comment {
        positive(&p["comment"]["id"])?;
    }
    if review {
        positive(&p["review"]["id"])?;
    }
    if family == "pull_request" && positive(&p["number"])? != number {
        return Err(BAD);
    }
    let action = p["action"].as_str().ok_or(BAD)?;
    let kind = match (family, action) {
        ("issues", "opened") => "issue_opened",
        ("issues", "closed") => "issue_closed",
        ("issues" | "pull_request", "assigned") if p["assignee"].is_object() => "assigned",
        ("issues" | "pull_request", "labeled") if p["label"].is_object() => "labeled",
        ("pull_request", "opened") => "pr_opened",
        ("pull_request", "synchronize") => "pr_pushed",
        ("pull_request", "closed") => {
            if target["merged"].as_bool().ok_or(BAD)? {
                "pr_merged"
            } else {
                "pr_closed"
            }
        }
        ("pull_request", "ready_for_review") => "pr_ready",
        ("pull_request", "review_requested")
            if p["requested_reviewer"].is_object() || p["requested_team"].is_object() =>
        {
            "review_requested"
        }
        ("issue_comment", "created") => "comment",
        ("pull_request_review_comment", "created") => "review_comment",
        ("pull_request_review", "submitted") => "review",
        _ => return Ok(None),
    };
    Ok(Some((kind, number)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signed_payload_shape_and_action_determine_each_family() {
        let pr = json!({"id":101,"number":7,"merged":true});
        let cases = [
            (
                "issues",
                json!({"action":"opened","issue":{"id":101,"number":7}}),
                "issue_opened",
            ),
            (
                "issues",
                json!({"action":"closed","issue":{"id":101,"number":7}}),
                "issue_closed",
            ),
            (
                "issues",
                json!({"action":"assigned","assignee":{"id":4},"issue":{"id":101,"number":7}}),
                "assigned",
            ),
            (
                "pull_request",
                json!({"action":"labeled","label":{"id":5},"number":7,"pull_request":pr}),
                "labeled",
            ),
            (
                "pull_request",
                json!({"action":"synchronize","number":7,"pull_request":pr}),
                "pr_pushed",
            ),
            (
                "pull_request",
                json!({"action":"closed","number":7,"pull_request":pr}),
                "pr_merged",
            ),
            (
                "pull_request",
                json!({"action":"closed","number":7,"pull_request":{"id":101,"number":7,"merged":false}}),
                "pr_closed",
            ),
            (
                "pull_request",
                json!({"action":"ready_for_review","number":7,"pull_request":pr}),
                "pr_ready",
            ),
            (
                "pull_request",
                json!({"action":"review_requested","requested_team":{"id":9},"number":7,"pull_request":pr}),
                "review_requested",
            ),
            (
                "issue_comment",
                json!({"action":"created","comment":{"id":53},"issue":{"id":101,"number":7,"pull_request":{}}}),
                "comment",
            ),
            (
                "pull_request_review",
                json!({"action":"submitted","review":{"id":55},"pull_request":pr}),
                "review",
            ),
            (
                "pull_request_review_comment",
                json!({"action":"created","comment":{"id":56},"pull_request":pr}),
                "review_comment",
            ),
        ];
        for (family, payload, kind) in cases {
            assert_eq!(classify(family, &payload), Ok(Some((kind, 7))));
        }
        assert_eq!(
            classify(
                "pull_request",
                &json!({"action":"opened","number":8,"pull_request":pr})
            ),
            Err(BAD)
        );
        assert_eq!(
            classify(
                "pull_request_review_comment",
                &json!({"action":"created","issue":{"id":101,"number":7},"comment":{"id":9}})
            ),
            Err(BAD)
        );
    }
}
