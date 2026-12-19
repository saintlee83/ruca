use super::*;
use crate::{Args, Devices, serve_host};
use anyhow::{Context, bail};
use clap::Parser;
use futures_util::{SinkExt, StreamExt};
use ruca_remote::{
    MobileProfile, Offer,
    jira_stream::{self, Read},
    terminal_follow::Route,
};
use ruca_transport::{
    offer::ParsedOffer,
    paired::{ClientHandshake, Session, Transport},
};
use ruca_workspace::Store;
use std::{fs, path::Path};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    time::timeout,
};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, tungstenite::Message};

const SITE: &str = "https://fixture.atlassian.net";
const TOKEN: &str = "private-host-token-canary";
const KEY: &str = "ENG-7";

struct Peer {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    channel: Session,
    token: String,
}
impl Peer {
    async fn open(link: &str, scope: &str) -> Result<Self> {
        let o = ParsedOffer::<Value>::read_for(link.as_bytes(), scope)?;
        let (mut ws, _) = tokio_tungstenite::connect_async(o.endpoint.as_str()).await?;
        let handshake = ClientHandshake::start(o.key, Transport::Direct)?;
        ws.send(Message::text(handshake.hello().to_string()))
            .await?;
        let ready = ws.next().await.context("closed before ready")??;
        let mut channel = handshake.accept_ready(&serde_json::from_str(ready.to_text()?)?)?;
        ws.send(Message::text(
            channel.seal_token_auth(&o.token, scope == "runtime")?,
        ))
        .await?;
        channel.accept_token_auth(ws.next().await.context("closed before auth")??.to_text()?)?;
        Ok(Self {
            ws,
            channel,
            token: o.token,
        })
    }
    async fn send(&mut self, id: &str, method: &str, params: Value) -> Result<()> {
        let p = ruca_transport::catalog::rpc_request(id, method, &self.token, Some(params));
        self.ws
            .send(Message::text(self.channel.seal_text(&p.to_string())?))
            .await?;
        Ok(())
    }
    async fn recv(&mut self) -> Result<Value> {
        let text = timeout(Duration::from_secs(4), self.ws.next())
            .await?
            .context("early EOF")??;
        let decoded = self.channel.open_text(text.to_text()?)?;
        ensure!(!decoded.contains(TOKEN), "credential reached peer");
        Ok(serde_json::from_str(&decoded)?)
    }
}
async fn host(
    dir: &Path,
    grant: Option<Grant>,
) -> Result<(String, String, JoinHandle<Result<()>>)> {
    libsodium_rs::ensure_init()?;
    fs::create_dir_all(dir)?;
    let runtime = dir.join("link");
    let mobile = dir.join("mobile");
    let args = Args::try_parse_from([
        "ruca-host",
        "--pairing-file",
        runtime.to_str().unwrap(),
        "--mobile-pairing-file",
        mobile.to_str().unwrap(),
    ])?;
    let task = tokio::spawn(serve_host(
        args,
        Devices::open(None)?,
        Store::new(dir.to_owned()),
        grant,
    ));
    timeout(Duration::from_secs(4), async {
        while !mobile.is_file() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    Ok((
        fs::read_to_string(runtime)?,
        fs::read_to_string(mobile)?,
        task,
    ))
}
async fn provider(listener: &TcpListener, target: &str) -> Result<TcpStream> {
    let (socket, _) = timeout(Duration::from_secs(4), listener.accept()).await??;
    let mut reader = BufReader::new(socket);
    let mut line = String::new();
    reader.read_line(&mut line).await?;
    ensure!(
        line == format!("GET /rest/api/3/{target} HTTP/1.1\r\n"),
        "unexpected request {line}"
    );
    let expected = format!(
        "Basic {}",
        STANDARD.encode(format!("host@example.invalid:{TOKEN}"))
    );
    let mut authenticated = false;
    loop {
        line.clear();
        ensure!(reader.read_line(&mut line).await? > 0, "truncated request");
        if line == "\r\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':')
            && k.eq_ignore_ascii_case("authorization")
        {
            authenticated = v.trim() == expected;
        }
    }
    ensure!(authenticated, "missing host-only credential");
    Ok(reader.into_inner())
}
async fn reply(mut socket: TcpStream, value: &Value) -> Result<()> {
    let body = serde_json::to_vec(value)?;
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    socket.write_all(head.as_bytes()).await?;
    socket.write_all(&body).await?;
    Ok(())
}
fn grant(listener: &TcpListener) -> Result<Grant> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let issue = client
        .get(format!(
            "http://{}/rest/api/3/issue/{KEY}",
            listener.local_addr()?
        ))
        .basic_auth("host@example.invalid", Some(TOKEN))
        .build()?;
    let site_request = client
        .get(format!("http://{}/rest/api/3", listener.local_addr()?))
        .basic_auth("host@example.invalid", Some(TOKEN))
        .build()?;
    Ok(Grant {
        reads: SiteReads::default(),
        viewer: Default::default(),
        site_request,
        site: SITE.into(),
        cloud: None,
        issues: BTreeMap::from([(KEY.to_owned(), issue)]),
        creations: BTreeMap::new(),
        comments: BTreeMap::new(),
        field_writes: BTreeMap::new(),
        assignments: BTreeMap::new(),
        transitions: BTreeMap::new(),
        client,
        capacity: Arc::new(Semaphore::new(4)),
    })
}

#[tokio::test]
async fn encrypted_scoped_jira_reads_preserve_chunk_order_and_host_credentials() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let service = TcpListener::bind("127.0.0.1:0").await?;
    let (link, invite, serving) =
        host(&temp.path().join("allowed"), Some(grant(&service)?)).await?;
    let mut peer = Peer::open(&link, "runtime").await?;
    peer.send(
        "read-only",
        "jira.addIssueComment",
        json!({"key":KEY,"siteId":SITE,"body":"test"}),
    )
    .await?;
    assert_eq!(peer.recv().await?["error"]["code"], "permission_denied");
    peer.send(
        "read-only-fields",
        "jira.updateIssue",
        json!({"key":KEY,"siteId":SITE,"updates":{"title":"forbidden"}}),
    )
    .await?;
    assert_eq!(peer.recv().await?["error"]["code"], "permission_denied");
    peer.send(
        "create-read-only",
        "jira.createIssue",
        json!({"siteId":SITE,"projectId":"20","issueTypeId":"4","title":"forbidden"}),
    )
    .await?;
    assert_eq!(peer.recv().await?["error"]["code"], "permission_denied");
    let mobile = MobileProfile::prepare(&invite)?.finish().await?;
    let code = serde_json::to_value(mobile)?;
    let mut mobile = Peer::open(code["code"].as_str().unwrap(), "mobile").await?;
    let params = json!({"key":KEY,"siteId":SITE});
    mobile
        .send("m", "jira.getIssueStream", params.clone())
        .await?;
    assert_eq!(mobile.recv().await?["error"]["code"], "permission_denied");
    let (closed, _, default_host) = host(&temp.path().join("default"), None).await?;
    let mut closed = Peer::open(&closed, "runtime").await?;
    closed
        .send("x", "jira.getIssueStream", params.clone())
        .await?;
    assert_eq!(closed.recv().await?["error"]["code"], "permission_denied");
    for p in [
        json!({"siteId":"elsewhere","key":KEY}),
        json!({"key":"OTHER-22"}),
        json!({"key":"../ENG-7"}),
    ] {
        peer.send("denied", "jira.getIssueStream", p).await?;
        assert_eq!(peer.recv().await?["error"]["code"], "permission_denied");
    }
    // Nothing above may reach the provider.
    assert!(
        timeout(Duration::from_millis(50), service.accept())
            .await
            .is_err()
    );
    let value = json!({"id":"77","key":KEY,"details":"가".repeat(256*1024-15)+"🌱🚀끝"});
    let read = || Offer::read(link.as_bytes()).unwrap();
    let mut chunks = Vec::new();
    let (done, wire) = tokio::join!(
        jira_stream::read(read(), Route::Direct, SITE, KEY, Read::Issue, |event| {
            chunks.push(event);
            Ok(())
        }),
        async { reply(provider(&service, "issue/ENG-7").await?, &value).await }
    );
    done?;
    wire?;
    let expected = Payload::new(&value)?
        .map(|c| json!({"type":"chunk","content":c}))
        .chain([json!({"type":"end"})])
        .collect::<Vec<_>>();
    assert_eq!(chunks.len(), 3);
    assert_eq!(chunks, expected);
    let page = json!({"comments":[{"body":"한글 🌱"}],"startAt":2});
    chunks.clear();
    let (done, wire) = tokio::join!(
        jira_stream::read(
            read(),
            Route::Direct,
            SITE,
            KEY,
            Read::Comments { start: 2, limit: 9 },
            |v| {
                chunks.push(v);
                Ok(())
            }
        ),
        async {
            reply(
                provider(&service, "issue/ENG-7?fields=key").await?,
                &json!({"key":KEY,"id":"77"}),
            )
            .await?;
            reply(
                provider(&service, "issue/77/comment?startAt=2&maxResults=9").await?,
                &page,
            )
            .await
        }
    );
    done?;
    wire?;
    assert_eq!(
        serde_json::from_str::<Value>(chunks[0]["content"].as_str().unwrap())?,
        page
    );
    assert_eq!(chunks[1], json!({"type":"end"}));
    peer.send("moved", "jira.issueCommentsStream", params.clone())
        .await?;
    reply(
        provider(&service, "issue/ENG-7?fields=key").await?,
        &json!({"key":"OTHER-7","id":"77"}),
    )
    .await?;
    assert_eq!(peer.recv().await?["error"]["code"], "permission_denied");
    for body in [
        json!({"key":KEY,"description":TOKEN}),
        json!({"key":KEY,"nested":{TOKEN:"reflected"}}),
    ] {
        peer.send("redact", "jira.getIssueStream", params.clone())
            .await?;
        reply(provider(&service, "issue/ENG-7").await?, &body).await?;
        assert_eq!(peer.recv().await?["error"]["code"], "jira_unavailable");
    }
    assert!(
        timeout(Duration::from_millis(50), service.accept())
            .await
            .is_err()
    );
    serving.abort();
    default_host.abort();
    Ok(())
}

#[tokio::test]
async fn cancelling_or_dropping_a_paired_read_closes_the_pending_provider_request() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let service = TcpListener::bind("127.0.0.1:0").await?;
    let (link, _, server) = host(temp.path(), Some(grant(&service)?)).await?;
    let mut first = Peer::open(&link, "runtime").await?;
    let mut other = Peer::open(&link, "runtime").await?;
    let p = json!({"key":KEY,"siteId":SITE});
    first
        .send("owner", "jira.getIssueStream", p.clone())
        .await?;
    let mut slow = provider(&service, "issue/ENG-7").await?;
    other
        .send(
            "wrong",
            "ruca.jira.cancelStream",
            json!({"requestId":"owner"}),
        )
        .await?;
    assert_eq!(other.recv().await?["error"]["code"], "permission_denied");
    first.send("busy", "jira.getIssueStream", p.clone()).await?;
    assert_eq!(first.recv().await?["error"]["code"], "stream_limit");
    first
        .send(
            "cancel",
            "ruca.jira.cancelStream",
            json!({"requestId":"owner"}),
        )
        .await?;
    assert_eq!(first.recv().await?["result"]["cancelled"], true);
    let mut byte = [0u8; 1];
    assert_eq!(
        timeout(Duration::from_secs(4), slow.read(&mut byte)).await??,
        0
    );
    first
        .send("early", "jira.getIssueStream", p.clone())
        .await?;
    let mut slow = provider(&service, "issue/ENG-7").await?;
    drop(first);
    assert_eq!(
        timeout(Duration::from_secs(4), slow.read(&mut byte)).await??,
        0
    );
    other.send("truncated", "jira.getIssueStream", p).await?;
    let mut truncated = provider(&service, "issue/ENG-7").await?;
    truncated
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 120\r\nConnection: close\r\n\r\n{")
        .await?;
    drop(truncated);
    assert_eq!(other.recv().await?["error"]["code"], "jira_unavailable");
    let offer = Offer::read(link.as_bytes())?;
    let mut seen = 0;
    let (r, w) = tokio::join!(
        jira_stream::read(offer, Route::Direct, SITE, KEY, Read::Issue, |_| {
            seen += 1;
            bail!("consumer closed")
        }),
        async {
            reply(
                provider(&service, "issue/ENG-7").await?,
                &json!({"key":KEY,"id":"77","title":"ok"}),
            )
            .await
        }
    );
    w?;
    assert!(r.is_err());
    assert_eq!(seen, 1);
    server.abort();
    Ok(())
}

#[tokio::test]
async fn selected_issue_summary_and_transitions_keep_site_scope_and_follow_numeric_id() -> Result<()>
{
    let temp = tempfile::tempdir()?;
    let service = TcpListener::bind("127.0.0.1:0").await?;
    let (link, _, task) = host(&temp.path().join("issues"), Some(grant(&service)?)).await?;
    let mut cli = Peer::open(&link, "runtime").await?;
    let params = json!({"key":KEY,"siteId":SITE,"strict":true});
    cli.send(
        "other",
        "jira.lookupIssueSummary",
        json!({"key":KEY,"siteId":"foreign"}),
    )
    .await?;
    assert_eq!(cli.recv().await?["error"]["code"], "permission_denied");
    assert!(
        timeout(Duration::from_millis(50), service.accept())
            .await
            .is_err()
    );
    cli.send("card", "jira.lookupIssueSummary", params.clone())
        .await?;
    let socket = provider(
        &service,
        "issue/ENG-7?fields=summary%2Cproject%2Cissuetype%2Cstatus%2Ccreated%2Cupdated",
    )
    .await?;
    let value = json!({"id":"77","key":KEY,"fields":{"summary":"Short title","project":{"key":"ENG","name":"Engineering"},"created":"yesterday","updated":"today","status":{"id":"1","name":"Backlog","statusCategory":{"key":"new"}},"extra":"private"}});
    reply(socket, &value).await?;
    let card = cli.recv().await?["result"].clone();
    assert_eq!(card["title"], "Short title");
    assert_eq!(card["project"]["name"], "Engineering");
    assert_eq!(card["status"]["categoryKey"], "new");
    assert!(!card.to_string().contains("private"));

    cli.send("actions", "jira.listTransitions", params.clone())
        .await?;
    reply(
        provider(&service, "issue/ENG-7?fields=key").await?,
        &json!({"id":"77","key":KEY}),
    )
    .await?;
    let data = json!({"transitions":[{"id":"9","name":"Start","to":{"id":"10","name":"In progress"},"fields":{"resolution":{"required":true,"schema":{"type":"string","ignored":"private"},"allowedValues":[{"name":"Fixed","secret":"private"}]}}}]});
    reply(
        provider(&service, "issue/77/transitions?expand=transitions.fields").await?,
        &data,
    )
    .await?;
    let list = cli.recv().await?["result"].clone();
    assert_eq!(
        list[0]["fields"][0],
        json!({"key":"resolution","name":"resolution","required":true,"schema":{"type":"string"},"allowedValues":[{"name":"Fixed"}]})
    );
    assert_eq!(list[0]["to"]["id"], "10");
    assert!(!list.to_string().contains("private"));
    cli.send("fallback", "jira.listTransitions", params.clone())
        .await?;
    reply(
        provider(&service, "issue/ENG-7?fields=key").await?,
        &json!({"id":"77","key":KEY}),
    )
    .await?;
    provider(&service, "issue/77/transitions?expand=transitions.fields")
        .await?
        .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        .await?;
    reply(
        provider(&service, "issue/77/transitions").await?,
        &json!({"transitions":[]}),
    )
    .await?;
    assert_eq!(cli.recv().await?["result"], json!([]));

    cli.send("moved", "jira.listTransitions", params.clone())
        .await?;
    reply(
        provider(&service, "issue/ENG-7?fields=key").await?,
        &json!({"id":"77","key":"ELSE-1"}),
    )
    .await?;
    assert_eq!(cli.recv().await?["error"]["code"], "permission_denied");
    cli.send("missing", "jira.lookupIssueSummary", params)
        .await?;
    provider(
        &service,
        "issue/ENG-7?fields=summary%2Cproject%2Cissuetype%2Cstatus%2Ccreated%2Cupdated",
    )
    .await?
    .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
    .await?;
    assert_eq!(cli.recv().await?["error"]["code"], "not-found");
    task.abort();
    Ok(())
}

#[tokio::test]
async fn directory_grants_scope_favourite_filters_member_emails_projects_and_assignable_users()
-> Result<()> {
    let temp = tempfile::tempdir()?;
    let service = TcpListener::bind("127.0.0.1:0").await?;
    let mut scoped = grant(&service)?;
    scoped.reads.share_jira_projects = true;
    let (limited, _, one) = host(&temp.path().join("projects"), Some(scoped)).await?;
    let mut peer = Peer::open(&limited, "runtime").await?;
    for method in [
        "jira.listFavouriteFilters",
        "jira.searchUsers",
        "jira.listAssignableUsers",
    ] {
        peer.send("deny", method, json!({"siteId":SITE})).await?;
        assert_eq!(peer.recv().await?["error"]["code"], "permission_denied");
    }
    peer.send(
        "pages",
        "jira.listProjects",
        json!({"siteId":"all","strict":true}),
    )
    .await?;
    reply(provider(&service,"project/search?maxResults=100&startAt=0").await?,&json!({"values":[{"id":"90","key":"Z","name":"Zulu","private":"never"}],"startAt":0,"isLast":false})).await?;
    reply(
        provider(&service, "project/search?maxResults=100&startAt=1").await?,
        &json!({"values":[{"id":"91","key":"A","name":"Alpha"}],"startAt":1,"isLast":true}),
    )
    .await?;
    let rows = peer.recv().await?["result"].clone();
    assert_eq!(rows[0]["id"], "91");
    assert_eq!(rows[1]["siteId"], SITE);
    assert!(!rows.to_string().contains("never"));
    peer.send("priorities", "jira.listPriorities", json!({"siteId":SITE}))
        .await?;
    reply(
        provider(&service, "priority").await?,
        &json!([{"id":"2","name":"Urgent","secret":"never"},{}]),
    )
    .await?;
    assert_eq!(
        peer.recv().await?["result"],
        json!([{"id":"2","name":"Urgent"}])
    );
    let mut scoped = grant(&service)?;
    scoped.reads.share_jira_favourites = true;
    scoped.reads.share_jira_users = true;
    let (link, _, two) = host(&temp.path().join("personal"), Some(scoped)).await?;
    let mut peer = Peer::open(&link, "runtime").await?;
    peer.send(
        "filters",
        "jira.listFavouriteFilters",
        json!({"siteId":SITE}),
    )
    .await?;
    reply(provider(&service,"filter/favourite?expand=jql").await?,&json!([{"id":5,"name":" Open ","jql":" status=Open "},{"id":"5","name":"dup","jql":"unused"},{"name":"incomplete"}])).await?;
    assert_eq!(
        peer.recv().await?["result"],
        json!({"filters":[{"id":"5","name":"Open","jql":"status=Open","siteId":SITE}],"truncated":true})
    );
    peer.send(
        "members",
        "jira.searchUsers",
        json!({"siteId":SITE,"query":" A & B "}),
    )
    .await?;
    let members = json!([{"accountId":"17","displayName":"Person","emailAddress":"person@example.invalid","avatarUrls":{"32x32":"pic"},"session":"never"},{ "displayName":"missing id"}]);
    reply(
        provider(&service, "user/search?maxResults=50&query=A+%26+B").await?,
        &members,
    )
    .await?;
    let visible = peer.recv().await?["result"].clone();
    assert_eq!(
        visible,
        json!([{"accountId":"17","displayName":"Person","email":"person@example.invalid","avatarUrl":"pic"}])
    );
    peer.send(
        "assign",
        "jira.listAssignableUsers",
        json!({"siteId":SITE,"key":KEY}),
    )
    .await?;
    reply(
        provider(&service, "issue/ENG-7?fields=key").await?,
        &json!({"key":KEY}),
    )
    .await?;
    reply(
        provider(
            &service,
            "user/assignable/search?maxResults=50&issueKey=ENG-7",
        )
        .await?,
        &members,
    )
    .await?;
    assert_eq!(peer.recv().await?["result"], visible);
    peer.send(
        "bound",
        "jira.listAssignableUsers",
        json!({"siteId":SITE,"key":"OTHER-8"}),
    )
    .await?;
    assert_eq!(peer.recv().await?["error"]["code"], "permission_denied");
    peer.send("tenant", "jira.searchUsers", json!({"siteId":"other"}))
        .await?;
    assert_eq!(peer.recv().await?["error"]["code"], "permission_denied");
    assert!(
        timeout(Duration::from_millis(50), service.accept())
            .await
            .is_err()
    );
    one.abort();
    two.abort();
    Ok(())
}

#[tokio::test]
async fn project_metadata_pins_project_before_reading_and_preserves_paged_field_options()
-> Result<()> {
    let temp = tempfile::tempdir()?;
    let service = TcpListener::bind("127.0.0.1:0").await?;
    let mut scoped = grant(&service)?;
    scoped
        .reads
        .share_jira_project_metadata
        .push(project::parse_grant("eng=78")?);
    assert!(project::parse_grant("../other=78").is_err());
    assert!(
        project::check_grants(&[
            project::parse_grant("ENG=78")?,
            project::parse_grant("TEAM=78")?
        ])
        .is_err()
    );
    let (link, _, task) = host(temp.path(), Some(scoped)).await?;
    let mut peer = Peer::open(&link, "runtime").await?;
    let p = json!({"siteId":SITE,"projectIdOrKey":"ENG","issueTypeId":"5","strict":true});
    for (method, args) in [
        (
            "jira.listCreateFields",
            json!({"siteId":SITE,"projectIdOrKey":"OTHER","issueTypeId":"5"}),
        ),
        (
            "jira.listIssueTypes",
            json!({"siteId":"other","projectIdOrKey":"ENG"}),
        ),
        ("jira.listProjects", json!({"siteId":SITE})),
    ] {
        peer.send("scope", method, args).await?;
        assert_eq!(peer.recv().await?["error"]["code"], "permission_denied");
    }
    peer.send("fields", "jira.listCreateFields", p.clone())
        .await?;
    reply(
        provider(&service, "project/78").await?,
        &json!({"key":"ENG","id":"78"}),
    )
    .await?;
    reply(provider(&service,"issue/createmeta/78/issuetypes/5?maxResults=100&startAt=0").await?,&json!({
        "startAt":0,"total":2,"fields":[{"key":"labels","name":"Choices","required":true,"schema":{"items":"string","secret":"never"},"allowedValues":[{"id":"7","value":"x","private":"never"}]}]
    })).await?;
    reply(
        provider(
            &service,
            "issue/createmeta/78/issuetypes/5?maxResults=100&startAt=1",
        )
        .await?,
        &json!({
            "startAt":1,"total":2,"fields":{"summary":{"schema":{"type":"string"}}}
        }),
    )
    .await?;
    assert_eq!(
        peer.recv().await?["result"],
        json!([
            {"key":"labels","name":"Choices","required":true,"schema":{"items":"string"},"allowedValues":[{"id":"7","value":"x"}]},
            {"key":"summary","name":"summary","required":false,"schema":{"type":"string"}}
        ])
    );
    peer.send("changed", "jira.listCreateFields", p).await?;
    reply(
        provider(&service, "project/78").await?,
        &json!({"id":"78","key":"MOVED"}),
    )
    .await?;
    assert_eq!(peer.recv().await?["error"]["code"], "permission_denied");
    peer.send(
        "bad-page",
        "jira.listIssueTypes",
        json!({"siteId":SITE,"projectIdOrKey":"78","strict":true}),
    )
    .await?;
    reply(
        provider(&service, "project/78").await?,
        &json!({"id":"78","key":"ENG"}),
    )
    .await?;
    reply(
        provider(
            &service,
            "issue/createmeta/78/issuetypes?maxResults=100&startAt=0",
        )
        .await?,
        &json!({"values":[],"isLast":true,"total":1}),
    )
    .await?;
    assert_eq!(peer.recv().await?["error"]["code"], "jira_unavailable");
    task.abort();
    Ok(())
}

#[tokio::test]
async fn connection_status_caches_only_the_approved_viewer_and_live_failure_invalidates_it()
-> Result<()> {
    let temp = tempfile::tempdir()?;
    let service = TcpListener::bind("127.0.0.1:0").await?;
    let mut scoped = grant(&service)?;
    scoped.reads.share_jira_connection = Some("person-1".into());
    let (link, _, task) = host(temp.path(), Some(scoped)).await?;
    let mut peer = Peer::open(&link, "runtime").await?;
    peer.send("other", "jira.testConnection", json!({"siteId":"other"}))
        .await?;
    assert_eq!(peer.recv().await?["error"]["code"], "permission_denied");
    let me = json!({"active":true,"accountId":"person-1","displayName":"Owner","avatarUrls":{"48x48":"avatar"},"unused":"private"});
    peer.send("cold", "jira.status", Value::Null).await?;
    reply(provider(&service, "myself").await?, &me).await?;
    let status = peer.recv().await?["result"].clone();
    assert_eq!(
        status["viewer"],
        json!({"accountId":"person-1","displayName":"Owner","avatarUrl":"avatar","email":null})
    );
    assert_eq!(status["sites"][0]["id"], SITE);
    peer.send("warm", "jira.readStatus", Value::Null).await?;
    assert_eq!(peer.recv().await?["result"], status);
    peer.send("changed", "jira.testConnection", json!({"siteId":SITE}))
        .await?;
    reply(
        provider(&service, "myself").await?,
        &json!({"active":true,"accountId":"new","displayName":"private-other"}),
    )
    .await?;
    let failure = peer.recv().await?["result"].clone();
    assert_eq!(failure["ok"], false);
    assert!(!failure.to_string().contains("private"));
    peer.send("retry", "jira.status", json!({})).await?;
    reply(provider(&service, "myself").await?, &me).await?;
    assert_eq!(peer.recv().await?["result"], status);
    peer.send("denied", "jira.searchUsers", json!({"siteId":SITE}))
        .await?;
    assert_eq!(peer.recv().await?["error"]["code"], "permission_denied");
    task.abort();
    Ok(())
}

#[tokio::test]
async fn approved_card_search_paginates_keys_without_sending_query_text_and_pins_comments()
-> Result<()> {
    let temp = tempfile::tempdir()?;
    let service = TcpListener::bind("127.0.0.1:0").await?;
    let mut approved = grant(&service)?;
    let mut second = approved.issues[KEY].try_clone().unwrap();
    second.url_mut().set_path("/rest/api/3/issue/ENG-9");
    approved.issues.insert("ENG-9".into(), second);
    let (link, _, task) = host(&temp.path().join("cards"), Some(approved)).await?;
    let mut cli = Peer::open(&link, "runtime").await?;
    for (method, p) in [
        ("jira.listIssues", json!({"siteId":"elsewhere"})),
        ("jira.searchIssues", json!({"siteId":SITE,"query":"   "})),
        (
            "jira.listIssues",
            json!({"siteId":SITE,"jql":"unrestricted"}),
        ),
        ("jira.listIssues", json!({"siteId":SITE,"after":"ENG-8"})),
        ("jira.getIssue", json!({"siteId":SITE,"key":"ENG-8"})),
        (
            "jira.issueComments",
            json!({"siteId":SITE,"key":KEY,"maxResults":101}),
        ),
    ] {
        cli.send("denied", method, p).await?;
        assert_eq!(cli.recv().await?["ok"], false);
    }
    assert!(
        timeout(Duration::from_millis(60), service.accept())
            .await
            .is_err()
    );
    let fields = "summary%2Cproject%2Cissuetype%2Cstatus%2Ccreated%2Cupdated";
    let issue = json!({"id":"77","key":KEY,"fields":{"summary":"Check payments","created":"before","updated":"today","extra":"not part of card"}});
    for (id, query, count) in [("match", "PAYMENTS", 1), ("empty", "OR project=other", 0)] {
        cli.send(
            id,
            "jira.searchIssues",
            json!({"siteId":SITE,"query":query,"limit":1}),
        )
        .await?;
        reply(
            provider(&service, &format!("issue/{KEY}?fields={fields}")).await?,
            &issue,
        )
        .await?;
        let row = cli.recv().await?;
        assert_eq!(row["result"]["issues"].as_array().unwrap().len(), count);
        assert_eq!(row["result"]["nextAfter"], KEY);
        assert!(!row.to_string().contains("not part of card"));
    }
    cli.send(
        "next",
        "jira.listIssues",
        json!({"siteId":SITE,"after":KEY}),
    )
    .await?;
    reply(
        provider(&service, &format!("issue/ENG-9?fields={fields}")).await?,
        &issue,
    )
    .await?;
    let wrong = cli.recv().await?;
    assert_eq!(wrong["result"]["unavailable"], json!(["ENG-9"]));
    assert_eq!(wrong["result"]["issues"], json!([]));
    assert!(wrong["result"]["nextAfter"].is_null());
    cli.send("detail", "jira.getIssue", json!({"key":KEY,"siteId":SITE}))
        .await?;
    reply(provider(&service, "issue/ENG-7").await?, &issue).await?;
    assert_eq!(cli.recv().await?["result"], issue);
    cli.send(
        "page",
        "jira.issueComments",
        json!({"key":KEY,"siteId":SITE,"startAt":3,"maxResults":2}),
    )
    .await?;
    reply(provider(&service, "issue/ENG-7?fields=key").await?, &issue).await?;
    let comments = json!({"startAt":3,"comments":[{"id":"9","body":"hello"}]});
    reply(
        provider(&service, "issue/77/comment?startAt=3&maxResults=2").await?,
        &comments,
    )
    .await?;
    assert_eq!(cli.recv().await?["result"], comments);
    task.abort();
    Ok(())
}

#[tokio::test]
async fn images_require_a_distinct_grant_ignore_provider_links_and_check_the_download() -> Result<()>
{
    let temp = tempfile::tempdir()?;
    let service = TcpListener::bind("127.0.0.1:0").await?;
    let mut permission = grant(&service)?;
    permission.reads.share_jira_image = vec![KEY.into(), "5".into()];
    let (link, _, serving) = host(&temp.path().join("images"), Some(permission)).await?;
    let mut cli = Peer::open(&link, "runtime").await?;
    let method = "jira.attachmentImage";
    for p in [
        json!({"siteId":SITE,"key":KEY,"attachmentId":"6"}),
        json!({"siteId":"other","key":KEY,"attachmentId":"5"}),
        json!({"siteId":SITE,"key":KEY,"attachmentId":"5","url":"https://elsewhere.invalid"}),
    ] {
        cli.send("denied", method, p).await?;
        assert_eq!(cli.recv().await?["ok"], false);
    }
    assert!(
        timeout(Duration::from_millis(50), service.accept())
            .await
            .is_err()
    );
    let request = json!({"siteId":SITE,"key":KEY,"attachmentId":"5"});
    const GIF: &[u8] =
        b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;";
    for outcome in ["ok", "redirect", "mismatch", "reflected"] {
        cli.send(outcome, method, request.clone()).await?;
        let mut payload = GIF.to_vec();
        if outcome == "reflected" {
            payload.extend_from_slice(TOKEN.as_bytes());
        }
        let item = json!({"id":"5","size":payload.len(),"mimeType":"image/gif","filename":"../outside.gif","content":"https://elsewhere.invalid/never"});
        reply(
            provider(&service, "issue/ENG-7?fields=attachment").await?,
            &json!({"key":KEY,"id":"77","fields":{"attachment":[item]}}),
        )
        .await?;
        let mut download = provider(&service, "attachment/content/5?redirect=false").await?;
        let head = if outcome == "redirect" {
            "HTTP/1.1 302 Found\r\nLocation: /other\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
        } else {
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: image/gif\r\nConnection: close\r\n\r\n",
                payload.len()
            )
        };
        download.write_all(head.as_bytes()).await?;
        if outcome != "redirect" {
            if outcome == "mismatch" {
                payload[0] = 0;
            }
            download.write_all(&payload).await?;
        }
        let result = cli.recv().await?;
        assert_eq!(result["ok"], outcome == "ok", "{result}");
        if outcome == "ok" {
            assert!(!result.to_string().contains("outside"));
            let path = temp.path().join("verified.gif");
            let save = || ruca_remote::jira_tasks::save_image(&result["result"], KEY, "5", &path);
            save()?;
            assert!(save().is_err());
            assert_eq!(fs::read(path)?, GIF);
            let mut forged = result["result"].clone();
            forged["sha256"] = "wrong".into();
            let path = temp.path().join("bad.gif");
            assert!(ruca_remote::jira_tasks::save_image(&forged, KEY, "5", &path).is_err());
            assert!(!path.exists());
        }
    }
    serving.abort();
    Ok(())
}
