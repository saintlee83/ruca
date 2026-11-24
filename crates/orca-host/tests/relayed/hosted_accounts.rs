use super::{HOST, certificates};
use anyhow::{Result, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use ring::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair},
};
use rustls::{
    ServerConfig,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Output, Stdio},
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    process::Command,
};
use tokio_rustls::TlsAcceptor;

const ACCESS: &str = "test-private-access-token";
const DEVICE: &str = "test-private-device-code";
const REFRESH: &str = "test-private-refresh-token";

fn cli(dir: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(HOST);
    cmd.arg("--identity-file")
        .arg(dir.join("host.db"))
        .arg("auth")
        .args(args);
    cmd
}
fn checked(out: Output) -> Result<Value> {
    ensure!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(serde_json::from_slice(&out.stdout)?)
}
fn login(dir: &Path, name: &str, issuer: &str) -> Command {
    let mut cmd = cli(
        dir,
        &[
            "login",
            name,
            "--issuer",
            issuer,
            "--client-id",
            "app",
            "--ca-file",
        ],
    );
    cmd.arg(dir.join("ca.pem"));
    cmd
}

#[tokio::test]
async fn hosted_accounts_device_grant_against_loopback_tls_issuer() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    certificates(dir)?;
    let init = Command::new(HOST)
        .arg("--identity-file")
        .arg(dir.join("host.db"))
        .arg("relay-identity")
        .output()
        .await?;
    ensure!(init.status.success(), "Host initialization failed");
    let _ = rustls::crypto::ring::default_provider().install_default();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("https://{}", listener.local_addr()?);
    let issuer = format!("{origin}/realm");
    let tls = TlsAcceptor::from(Arc::new(
        ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from_pem_file(dir.join("server.pem"))?],
                PrivateKeyDer::from_pem_file(dir.join("server.key"))?,
            )?,
    ));
    let rng = SystemRandom::new();
    let der = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
        .expect("generate test signing key");
    let signing = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, der.as_ref(), &rng)
        .expect("parse test signing key");
    let state = Arc::new(AtomicU8::new(0));
    let mode = state.clone();
    let target = issuer.clone();
    let server = tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await?;
            let mut io = BufReader::new(tls.accept(stream).await?);
            let mut first = String::new();
            io.read_line(&mut first).await?;
            let mut length = 0;
            loop {
                let mut header = String::new();
                let n = io.read_line(&mut header).await?;
                ensure!(n > 0 && n < 4096);
                if header == "\r\n" {
                    break;
                }
                if let Some(n) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse()?;
                }
            }
            ensure!(length < 4096);
            let mut body = vec![0; length];
            io.read_exact(&mut body).await?;
            let form = form_urlencoded::parse(&body).collect::<std::collections::BTreeMap<_, _>>();
            let mode = mode.load(Ordering::SeqCst);
            let (status, value) = match first.split_whitespace().nth(1).unwrap() {
                "/realm/.well-known/openid-configuration" => (
                    200,
                    json!({"issuer":if mode==4 {"https://other.invalid/realm"}else{&target},
                    "token_endpoint":if mode==5 {"https://other.invalid/token".to_owned()}else{format!("{origin}/token")},
                    "device_authorization_endpoint":format!("{origin}/device"),"jwks_uri":format!("{origin}/jwks"),"id_token_signing_alg_values_supported":["ES256"]}),
                ),
                "/device" => {
                    assert_eq!(form["scope"], "openid organization:*");
                    assert_eq!(form["client_id"], "app");
                    (
                        200,
                        json!({"device_code":DEVICE,"user_code":"ABCD-WXYZ","verification_uri":format!("{origin}/verify"),"expires_in":45,"interval":1}),
                    )
                }
                "/token" => {
                    assert_eq!(
                        form["grant_type"],
                        "urn:ietf:params:oauth:grant-type:device_code"
                    );
                    assert_eq!(form["device_code"], DEVICE);
                    assert_eq!(form["client_id"], "app");
                    if mode == 2 {
                        (
                            400,
                            json!({"error":"access_denied","error_description":REFRESH}),
                        )
                    } else {
                        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
                        let payload = json!({"iss":target,"sub":if mode==6 {"different-subject"}else{"me"},"aud":if mode==1 {"untrusted-client"}else{"app"},
                           "iat":now,"exp":now+180,"organization":{"engineering":{"id":"org-a"}}});
                        let header = B64.encode(br#"{"alg":"ES256","kid":"fixture"}"#);
                        let signed =
                            format!("{header}.{}", B64.encode(serde_json::to_vec(&payload)?));
                        let mut sig = signing
                            .sign(&rng, signed.as_bytes())
                            .expect("sign fixture")
                            .as_ref()
                            .to_vec();
                        if mode == 3 {
                            sig[0] ^= 1;
                        }
                        (
                            200,
                            json!({"token_type":"Bearer","access_token":ACCESS,"refresh_token":REFRESH,"id_token":format!("{signed}.{}",B64.encode(sig))}),
                        )
                    }
                }
                "/jwks" => {
                    let q = signing.public_key().as_ref();
                    (
                        200,
                        json!({"keys":[{"kid":"fixture","kty":"EC","crv":"P-256","alg":"ES256","x":B64.encode(&q[1..33]),"y":B64.encode(&q[33..])}]}),
                    )
                }
                x => anyhow::bail!("Unexpected issuer fixture path {x}"),
            };
            let data = value.to_string();
            let reply = format!(
                "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{data}",
                if status == 200 { "OK" } else { "Bad Request" },
                data.len()
            );
            io.get_mut().write_all(reply.as_bytes()).await?;
            io.get_mut().shutdown().await?;
        }
        #[allow(unreachable_code)]
        Ok::<(), anyhow::Error>(())
    });
    let first = login(dir, "work", &issuer).output().await?;
    assert!(String::from_utf8_lossy(&first.stderr).contains("ABCD-WXYZ"));
    let account = &checked(first)?["accounts"][0];
    assert_eq!(account["signedIn"], true);
    assert_eq!(account["organizations"]["engineering"], "org-a");
    let next = checked(cli(dir, &["select-org", "work", "org-a"]).output().await?)?;
    assert_eq!(next["accounts"][0]["selectedOrg"], "org-a");
    assert!(
        !cli(dir, &["select-org", "work", "org-z"])
            .output()
            .await?
            .status
            .success()
    );
    state.store(6, Ordering::SeqCst);
    checked(login(dir, "second", &issuer).output().await?)?;
    let mut watcher = cli(dir, &["watch", "--timeout", "2"])
        .stdout(Stdio::piped())
        .spawn()?;
    let mut changes = BufReader::new(watcher.stdout.take().unwrap()).lines();
    assert!(changes.next_line().await?.is_some());
    let switched = checked(cli(dir, &["select", "second"]).output().await?)?;
    assert!(
        switched["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["name"] == "second" && a["selected"] == true)
    );
    let update: Value = serde_json::from_str(&changes.next_line().await?.unwrap())?;
    assert_eq!(update, switched);
    assert!(watcher.wait().await?.success());
    for failure in [1, 2, 3, 4, 5, 6] {
        state.store(failure, Ordering::SeqCst);
        let out = login(dir, "work", &issuer).output().await?;
        assert!(
            !out.status.success(),
            "unexpected sign-in success for mode {failure}"
        );
        let rendered = format!(
            "{} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        for secret in [DEVICE, ACCESS, REFRESH] {
            assert!(!rendered.contains(secret));
        }
    }
    state.store(0, Ordering::SeqCst);
    let mut in_flight = login(dir, "work", &issuer).stderr(Stdio::piped()).spawn()?;
    let mut prompt = String::new();
    BufReader::new(in_flight.stderr.take().unwrap())
        .read_line(&mut prompt)
        .await?;
    assert!(prompt.contains("ABCD-WXYZ"));
    checked(cli(dir, &["logout", "work"]).output().await?)?;
    assert!(!in_flight.wait().await?.success());
    let snapshot = checked(cli(dir, &["status"]).output().await?)?;
    assert_eq!(snapshot["accounts"].as_array().unwrap().len(), 1);
    assert_eq!(snapshot["accounts"][0]["name"], "second");
    let file = fs::read(dir.join("host.db"))?;
    for secret in [DEVICE, ACCESS, REFRESH] {
        assert!(!file.windows(secret.len()).any(|w| w == secret.as_bytes()));
    }
    server.abort();
    Ok(())
}
