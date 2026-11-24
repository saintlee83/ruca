use std::{
    fs,
    io::{BufRead, BufReader as StdReader},
    path::Path,
    process::{Child, Command, Stdio},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::{SinkExt, StreamExt};
use ring::hmac;
use serde_json::Value;
use tempfile::tempdir;
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    time::timeout,
};
use tokio_rustls::{
    TlsAcceptor, TlsConnector,
    client::TlsStream,
    rustls::{
        ClientConfig, RootCertStore, ServerConfig,
        pki_types::{CertificateDer, PrivateKeyDer, ServerName, pem::PemObject},
    },
};
use tokio_tungstenite::{
    WebSocketStream, client_async,
    tungstenite::{
        Message,
        client::IntoClientRequest,
        handshake::derive_accept_key,
        protocol::{CloseFrame, Role, frame::coding::CloseCode},
    },
};

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn certificates(dir: &Path) -> Result<(TlsConnector, TlsAcceptor)> {
    fs::write(
        dir.join("extensions"),
        "subjectAltName=DNS:localhost,IP:127.0.0.1\nbasicConstraints=critical,CA:FALSE\nextendedKeyUsage=serverAuth\n",
    )?;
    for args in [
        vec![
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-nodes",
            "-days",
            "1",
            "-subj",
            "/CN=Orca Test CA",
            "-addext",
            "basicConstraints=critical,CA:TRUE",
            "-out",
            "ca.pem",
            "-keyout",
            "ca.key",
        ],
        vec![
            "req",
            "-new",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-nodes",
            "-subj",
            "/CN=localhost",
            "-out",
            "leaf.csr",
            "-keyout",
            "leaf.key",
        ],
        vec![
            "x509",
            "-req",
            "-in",
            "leaf.csr",
            "-CA",
            "ca.pem",
            "-CAkey",
            "ca.key",
            "-set_serial",
            "2",
            "-days",
            "1",
            "-extfile",
            "extensions",
            "-out",
            "leaf.pem",
        ],
    ] {
        let out = Command::new("openssl")
            .args(args)
            .current_dir(dir)
            .output()
            .context("OpenSSL is required for the TLS integration test")?;
        ensure!(
            out.status.success(),
            "OpenSSL failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let mut roots = RootCertStore::empty();
    roots.add(CertificateDer::from_pem_file(dir.join("ca.pem"))?)?;
    let client = ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let server = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from_pem_file(dir.join("leaf.pem"))?],
            PrivateKeyDer::from_pem_file(dir.join("leaf.key"))?,
        )?;
    Ok((
        TlsConnector::from(Arc::new(client)),
        TlsAcceptor::from(Arc::new(server)),
    ))
}

async fn head(reader: &mut (impl AsyncBufRead + Unpin)) -> Result<String> {
    let mut text = String::new();
    while !text.ends_with("\r\n\r\n") {
        ensure!(reader.read_line(&mut text).await? > 0, "Premature EOF");
        ensure!(text.len() < 32768);
    }
    Ok(text)
}

fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.trim())
}

async fn edge(stream: TcpStream, tls: TlsAcceptor, seen: mpsc::Sender<String>) -> Result<()> {
    let mut io = BufReader::new(tls.accept(stream).await?);
    let text = head(&mut io).await?;
    seen.send(text.clone()).await?;
    if let Some(key) = header(&text, "sec-websocket-key") {
        if header(&text, "authorization").is_none() {
            io.write_all(
                b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await?;
            io.shutdown().await?;
            return Ok(());
        }
        let accept = derive_accept_key(key.as_bytes());
        io.write_all(format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n").as_bytes()).await?;
        let mut ws = WebSocketStream::from_raw_socket(io, Role::Server, None).await;
        while let Some(message) = ws.next().await {
            match message? {
                Message::Text(_) => {
                    ws.close(Some(CloseFrame {
                        code: CloseCode::Library(4409),
                        reason: "host not on this cell".into(),
                    }))
                    .await?;
                    break;
                }
                msg @ Message::Binary(_) => ws.send(msg).await?,
                _ => break,
            }
        }
    } else {
        let mut payload = vec![0; header(&text, "content-length").unwrap_or("0").parse()?];
        io.read_exact(&mut payload).await?;
        io.write_all(format!("HTTP/1.1 200 OK\r\nConnection: close, x-private-hop\r\nx-private-hop: strip\r\nContent-Length: {}\r\n\r\n",payload.len()).as_bytes()).await?;
        io.write_all(&payload).await?;
        io.shutdown().await?;
    }
    Ok(())
}

async fn connect(client: &TlsConnector, port: u16) -> Result<TlsStream<TcpStream>> {
    let stream = TcpStream::connect(("127.0.0.1", port)).await?;
    Ok(client
        .connect(ServerName::try_from("localhost")?, stream)
        .await?)
}

async fn request(client: &TlsConnector, port: u16, request: &str) -> Result<(String, Vec<u8>)> {
    let mut io = BufReader::new(connect(client, port).await?);
    io.write_all(request.as_bytes()).await?;
    let text = head(&mut io).await?;
    let mut body = vec![0; header(&text, "content-length").unwrap_or("0").parse()?];
    io.read_exact(&mut body).await?;
    Ok((text, body))
}

async fn health(port: u16) -> Result<Value> {
    let mut io = BufReader::new(TcpStream::connect(("127.0.0.1", port)).await?);
    io.write_all(b"GET /stats HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await?;
    let text = head(&mut io).await?;
    let mut body = vec![
        0;
        header(&text, "content-length")
            .context("Stats length")?
            .parse()?
    ];
    io.read_exact(&mut body).await?;
    Ok(serde_json::from_slice(&body)?)
}

#[tokio::test]
async fn tls_http_and_websocket_reach_the_edge() -> Result<()> {
    timeout(Duration::from_secs(30), exercise()).await?
}

async fn exercise() -> Result<()> {
    let dir = tempdir()?;
    let (client, tls) = certificates(dir.path())?;
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let edge_port = listener.local_addr()?.port();
    let (send, mut seen) = mpsc::channel(8);
    let (swap_tls, edge_tls) = tokio::sync::watch::channel(tls.clone());
    tokio::spawn(async move {
        while let Ok((io, _)) = listener.accept().await {
            let (tls, send) = (edge_tls.borrow().clone(), send.clone());
            tokio::spawn(async move {
                let _ = edge(io, tls, send).await;
            });
        }
    });
    fs::write(
        dir.path().join("secret"),
        format!("\u{feff}{}\n", "s".repeat(40)),
    )?;
    let mut process = Process(
        Command::new(env!("CARGO_BIN_EXE_ruca-relay-ingress"))
            .current_dir(dir.path())
            .envs([
                ("HOST", "127.0.0.1"),
                ("PORT", "0"),
                ("HEALTH_HOST", "127.0.0.1"),
                ("HEALTH_PORT", "0"),
                ("INGRESS_NAME", "cn"),
                ("INGRESS_ORIGIN", "https://cn.relay.example"),
                ("INGRESS_SECRET_FILE", "secret"),
                ("UPSTREAM_CA_FILE", "ca.pem"),
                ("TLS_CERT_FILE", "leaf.pem"),
                ("TLS_KEY_FILE", "leaf.key"),
                ("DRAIN_DELAY_MS", "100"),
                ("DRAIN_MS", "400"),
            ])
            .env("UPSTREAM_URL", format!("https://127.0.0.1:{edge_port}"))
            .stdout(Stdio::piped())
            .spawn()?,
    );
    let mut logs = StdReader::new(process.0.stdout.take().unwrap());
    let mut line = String::new();
    logs.read_line(&mut line)?;
    let start: Value = serde_json::from_str(&line)?;
    let port = start["port"].as_u64().unwrap() as u16;
    let health_port = start["healthPort"].as_u64().unwrap() as u16;
    let (meta,body)=request(&client,port,"POST /v1/test?x=1 HTTP/1.1\r\nHost: localhost\r\nX-Orca-Ingress: fake\r\nX-Edge-Origin: fake\r\nX-Forwarded-For: fake\r\nConnection: close, x-client-hop\r\nX-Client-Hop: hidden\r\nAuthorization: Bearer t\r\nContent-Length: 5\r\n\r\nhello").await?;
    assert!(meta.starts_with("HTTP/1.1 200 "));
    assert_eq!(body, b"hello");
    assert!(header(&meta, "x-private-hop").is_none());
    let received = seen.recv().await.unwrap();
    assert!(received.starts_with("POST /v1/test?x=1 HTTP/1.1\r\n"));
    assert_eq!(
        header(&received, "host"),
        Some(format!("127.0.0.1:{edge_port}").as_str())
    );
    assert_eq!(header(&received, "authorization"), Some("Bearer t"));
    for key in ["x-client-hop", "x-edge-origin", "x-forwarded-for"] {
        assert!(header(&received, key).is_none());
    }
    let signed = header(&received, "x-orca-ingress").unwrap();
    assert!(signed.starts_with("v1 cn https://cn.relay.example 127.0.0.1 "));
    let (fields, mac) = signed.rsplit_once(' ').unwrap();
    let key = hmac::Key::new(hmac::HMAC_SHA256, &[b's'; 40]);
    assert!(hmac::verify(&key, fields.as_bytes(), &URL_SAFE_NO_PAD.decode(mac)?).is_ok());
    let (refused, _) = request(
        &client,
        port,
        "GET /__admin/test HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    )
    .await?;
    assert!(refused.starts_with("HTTP/1.1 404 "));
    let url = format!("wss://localhost:{port}/v1/host/control");
    let do_ws = || async {
        let mut req = url.clone().into_client_request()?;
        req.headers_mut()
            .insert("authorization", "Bearer token".parse()?);
        Ok::<_, anyhow::Error>(client_async(req, connect(&client, port).await?).await?.0)
    };
    let mut ws = do_ws().await?;
    let big = vec![42u8; 4 * 1024 * 1024];
    ws.send(Message::binary(big.clone())).await?;
    assert_eq!(ws.next().await.unwrap()?.into_data(), big);
    ws.send(Message::text("close-me")).await?;
    let Message::Close(Some(frame)) = ws.next().await.unwrap()? else {
        anyhow::bail!("Missing close frame")
    };
    assert_eq!(u16::from(frame.code), 4409);
    assert_eq!(frame.reason, "host not on this cell");
    let refused = client_async(url.clone(), connect(&client, port).await?)
        .await
        .unwrap_err();
    assert!(
        matches!(refused,tokio_tungstenite::tungstenite::Error::Http(res) if res.status()==401)
    );
    let stats = health(health_port).await?;
    assert_eq!(stats["upgrades"]["control:101"], 1);
    assert_eq!(stats["upgrades"]["control:401"], 1);
    assert_eq!(stats["requests"], 1);
    let untrusted = tempdir()?;
    let (_, different_ca) = certificates(untrusted.path())?;
    swap_tls.send_replace(different_ca);
    let (failed, _) = request(
        &client,
        port,
        "GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await?;
    assert!(failed.starts_with("HTTP/1.1 502 "));
    assert_eq!(health(health_port).await?["upstreamErrors"], 1);
    swap_tls.send_replace(tls);
    #[cfg(unix)]
    {
        let mut pending = do_ws().await?;
        let signal = |sig| {
            Command::new("kill")
                .arg(sig)
                .arg(process.0.id().to_string())
                .status()
        };
        assert!(signal("-HUP")?.success());
        line.clear();
        logs.read_line(&mut line)?;
        assert!(line.contains("tls_reloaded"));
        fs::write(dir.path().join("leaf.pem"), "invalid")?;
        assert!(signal("-HUP")?.success());
        line.clear();
        logs.read_line(&mut line)?;
        assert!(line.contains("tls_reload_failed"));
        assert!(
            request(
                &client,
                port,
                "GET /local HTTP/1.1\r\nHost: localhost\r\n\r\n"
            )
            .await?
            .0
            .starts_with("HTTP/1.1 404 ")
        );
        assert!(signal("-TERM")?.success());
        line.clear();
        logs.read_line(&mut line)?;
        assert!(line.contains("drain_start"));
        assert_eq!(health(health_port).await?["draining"], true);
        assert!(pending.next().await.is_none_or(|r| r.is_err()));
        assert!(process.0.wait()?.success());
        line.clear();
        logs.read_line(&mut line)?;
        assert!(line.contains("drain_done"));
        assert_eq!(serde_json::from_str::<Value>(&line)?["cut"], 1);
    }
    Ok(())
}
