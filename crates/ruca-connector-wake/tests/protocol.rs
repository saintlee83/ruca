use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use futures_util::{SinkExt, StreamExt};
use ring::{
    digest, hmac,
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair},
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader},
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{net::TcpStream, time::timeout};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Message, client::IntoClientRequest},
};
type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;
const ADMIN: &str = "0123456789012345678901234567890123456789";
const NEXT: &str = "abcdefghijabcdefghijabcdefghijabcdefghij";
const MID: &str = "mq3gpa31P03h_1M28a";
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}
fn digest(raw: &[u8]) -> String {
    B64.encode(digest::digest(&digest::SHA256, raw))
}
fn signed(alg: &str, c: &Value, sign: impl FnOnce(&[u8]) -> Vec<u8>) -> String {
    let text = format!(
        "{}.{}",
        B64.encode(json!({"alg":alg,"kid":"test"}).to_string()),
        B64.encode(c.to_string())
    );
    format!("{}.{}", text, B64.encode(sign(text.as_bytes())))
}
fn mint(key: &EcdsaKeyPair, c: &Value) -> String {
    signed("ES256", c, |raw| {
        key.sign(&SystemRandom::new(), raw)
            .unwrap()
            .as_ref()
            .to_vec()
    })
}
fn publish(claims: &Value, key: &str) -> String {
    signed("HS256", claims, |raw| {
        hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key.as_bytes()), raw)
            .as_ref()
            .to_vec()
    })
}
struct Running {
    process: Child,
    addr: String,
}
impl Running {
    fn start(dir: &Path, jwks: &str) -> Result<Self> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-connector-wake"));
        command.env_clear();
        // Winsock needs SystemRoot to load the built-in service providers.
        #[cfg(windows)]
        if let Some(root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", root);
        }
        let mut process = command
            .env("WAKE_JWKS", jwks)
            .env("HOST", "127.0.0.1")
            .env("PORT", "0")
            .env("ORCA_WAKE_DATA_DIR", dir)
            .env("WAKE_ADMIN_KEY", ADMIN)
            .env("WAKE_ADMIN_KEY_NEXT", NEXT)
            .env("WAKE_ADMIN_ISSUER", "publisher")
            .env("WAKE_AUTH_ISSUER", "identity")
            .stdout(Stdio::piped())
            .spawn()?;
        let mut line = String::new();
        if BufReader::new(process.stdout.take().unwrap()).read_line(&mut line)? == 0 {
            anyhow::bail!("Wake service closed stdout before reporting its port");
        }
        let port = serde_json::from_str::<Value>(&line)?["port"]
            .as_u64()
            .context("missing port")?;
        Ok(Self {
            process,
            addr: format!("127.0.0.1:{port}"),
        })
    }
    async fn ws(&self, token: &str) -> Result<Ws> {
        let mut req = format!("ws://{}/v1/connector/wake", self.addr).into_client_request()?;
        req.headers_mut()
            .insert("authorization", format!("Bearer {token}").parse()?);
        Ok(connect_async(req).await?.0)
    }
    async fn post(
        &self,
        http: &reqwest::Client,
        body: &str,
        token: &str,
    ) -> Result<reqwest::Response> {
        Ok(http
            .post(format!("http://{}/__admin/wake", self.addr))
            .bearer_auth(token)
            .body(body.to_owned())
            .send()
            .await?)
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}
async fn frame(ws: &mut Ws) -> Result<Message> {
    Ok(timeout(Duration::from_secs(3), ws.next())
        .await?
        .context("socket ended")??)
}
#[tokio::test]
async fn original_signed_wake_delivers_replaces_and_deduplicates_after_restart() -> Result<()> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let rng = SystemRandom::new();
    let pk = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
    let key =
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pk.as_ref(), &rng).unwrap();
    let q = key.public_key().as_ref();
    let jwks=json!({"keys":[{"alg":"ES256","kid":"test","kty":"EC","crv":"P-256","x":B64.encode(&q[1..33]),"y":B64.encode(&q[33..])}]}).to_string();
    let tmp = tempfile::tempdir()?;
    let server = Running::start(tmp.path(), &jwks)?;
    let claims = json!({"purpose":"connector-wake","sub":"user","mid":MID,"aud":"orca-connector-wake","iss":"identity","exp":now()+300});
    for (k, v) in [
        ("aud", "orca-connector"),
        ("purpose", "host-control"),
        ("iss", "untrusted"),
        ("mid", "bad:0123456789abcdef"),
    ] {
        let mut wrong = claims.clone();
        wrong[k] = json!(v);
        ensure!(server.ws(&mint(&key, &wrong)).await.is_err());
    }
    let jwt = mint(&key, &claims);
    let mut first = server.ws(&jwt).await?;
    first.send(Message::text(r#"{"type":"keepalive"}"#)).await?;
    assert_eq!(
        frame(&mut first).await?.to_text()?,
        r#"{"type":"keepalive-ack"}"#
    );
    let mut host = server.ws(&jwt).await?;
    assert!(matches!(frame(&mut first).await?,Message::Close(Some(c)) if u16::from(c.code)==4409));
    let body =
        json!({"hosts":[format!("user:{MID}"),format!("user:{MID}"),format!("offline:{MID}")]})
            .to_string();
    let cmd = json!({"aud":"orca-connector-wake-admin","iss":"publisher","iat":now(),"exp":now()+60,"purpose":"connector-wake-admin","op":"wake","bodySha256":digest(body.as_bytes())});
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()?;
    let admin = publish(&cmd, NEXT);
    for (k, v) in [
        ("iss", json!("bad")),
        ("purpose", json!("wake")),
        ("op", json!("erase")),
        ("iat", json!(now() - 121)),
        ("exp", json!(now() - 1)),
    ] {
        let mut bad = cmd.clone();
        bad[k] = v;
        assert_eq!(
            server
                .post(&http, &body, &publish(&bad, ADMIN))
                .await?
                .status(),
            401
        );
    }
    assert_eq!(
        server
            .post(&http, &format!("{body} "), &admin)
            .await?
            .status(),
        401
    );
    assert_eq!(server.post(&http, &body, &jwt).await?.status(), 401);
    let expected = json!({"delivered":1,"noSocket":1,"error":0});
    assert_eq!(
        server
            .post(&http, &body, &admin)
            .await?
            .error_for_status()?
            .json::<Value>()
            .await?,
        expected
    );
    assert_eq!(frame(&mut host).await?.to_text()?, r#"{"type":"wake"}"#);
    assert_eq!(
        server
            .post(&http, &body, &admin)
            .await?
            .error_for_status()?
            .json::<Value>()
            .await?,
        expected
    );
    host.send(Message::text(r#"{"type":"keepalive"}"#)).await?;
    assert_eq!(
        frame(&mut host).await?.to_text()?,
        r#"{"type":"keepalive-ack"}"#
    );
    host.send(Message::binary(vec![0; 1025])).await?;
    assert!(matches!(frame(&mut host).await?,Message::Close(Some(c)) if u16::from(c.code)==1009));
    drop(server);
    let server = Running::start(tmp.path(), &jwks)?;
    assert_eq!(
        server
            .post(&http, &body, &admin)
            .await?
            .error_for_status()?
            .json::<Value>()
            .await?,
        expected
    );
    let mut another = cmd;
    another["jti"] = json!("later");
    assert_eq!(
        server
            .post(&http, &body, &publish(&another, ADMIN))
            .await?
            .error_for_status()?
            .json::<Value>()
            .await?,
        json!({"delivered":0,"noSocket":2,"error":0})
    );
    assert!(fs::metadata(tmp.path().join("wake.sqlite3"))?.len() > 0);
    Ok(())
}
