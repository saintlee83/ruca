use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair},
};
use ruca_remote::{MobileProfile, Query};
use ruca_workspace::{ProjectKind, Store};
use rustls::{
    ServerConfig,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use serde_json::{Value, json};
use std::{
    env, fs,
    path::Path,
    process::{Child, Command},
    sync::Arc,
    time::Duration,
};
use tokio::{net::TcpListener, sync::watch, time::Instant};
use tokio_rustls::TlsAcceptor;
const HOST: &str = env!("CARGO_BIN_EXE_ruca-host");
struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn certificates(dir: &Path) -> Result<()> {
    fs::write(
        dir.join("san"),
        "subjectAltName=IP:127.0.0.1\nbasicConstraints=critical,CA:FALSE\nextendedKeyUsage=serverAuth\n",
    )?;
    for args in [
        [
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
            "/CN=Test CA",
            "-addext",
            "basicConstraints=critical,CA:TRUE",
            "-keyout",
            "ca.key",
            "-out",
            "ca.pem",
        ]
        .as_slice(),
        &[
            "req",
            "-new",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-nodes",
            "-subj",
            "/CN=127.0.0.1",
            "-keyout",
            "server.key",
            "-out",
            "server.csr",
        ],
        &[
            "x509",
            "-req",
            "-in",
            "server.csr",
            "-CA",
            "ca.pem",
            "-CAkey",
            "ca.key",
            "-set_serial",
            "2",
            "-days",
            "1",
            "-extfile",
            "san",
            "-out",
            "server.pem",
        ],
    ] {
        let r = Command::new("openssl")
            .current_dir(dir)
            .args(args)
            .output()?;
        ensure!(
            r.status.success(),
            "Could not create local test certificate"
        );
    }
    Ok(())
}
#[tokio::test]
async fn rust_host_mobile_catalog_over_authenticated_tls_relay() -> Result<()> {
    // Each test process has its own trust roots. Other workspace tests keep their native TLS configuration.
    let Some(dir) = env::var_os("ORCA_TEST_RELAY_PRIVATE_DIR") else {
        let temp = tempfile::tempdir()?;
        certificates(temp.path())?;
        let run = Command::new(env::current_exe()?)
            .args([
                "--exact",
                "rust_host_mobile_catalog_over_authenticated_tls_relay",
                "--nocapture",
            ])
            .env("ORCA_TEST_RELAY_PRIVATE_DIR", temp.path())
            .env("ORCA_RELAY_CA_FILE", temp.path().join("ca.pem"))
            .status()?;
        ensure!(run.success(), "Native relay subprocess failed");
        return Ok(());
    };
    let dir = Path::new(&dir);
    let _ = rustls::crypto::ring::default_provider().install_default();
    let db = dir.join("identity.sqlite");
    let identity = Command::new(HOST)
        .arg("--identity-file")
        .arg(&db)
        .arg("relay-identity")
        .output()?;
    ensure!(
        identity.status.success(),
        "Could not initialize host identity"
    );
    let host_id: Value = serde_json::from_slice(&identity.stdout)?;
    let rng = SystemRandom::new();
    let key = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
        .expect("generate test signing key");
    let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, key.as_ref(), &rng)
        .expect("read test signing key");
    let pk = key.public_key().as_ref();
    let jwks=json!({"keys":[{"kty":"EC","crv":"P-256","kid":"fixture","x":URL_SAFE_NO_PAD.encode(&pk[1..33]),"y":URL_SAFE_NO_PAD.encode(&pk[33..])}]}).to_string();
    let claims = json!({"purpose":"host-control","sub":"user","prof":"test","relayHostId":host_id["relayHostId"],"aud":"relay","iss":"fixture","exp":ruca_relay_client::now()/1000+600});
    let signed = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(br#"{"kid":"fixture","alg":"ES256"}"#),
        URL_SAFE_NO_PAD.encode(claims.to_string())
    );
    let jwt = dir.join("relay.jwt");
    fs::write(
        &jwt,
        format!(
            "{signed}.{}",
            URL_SAFE_NO_PAD.encode(
                key.sign(&rng, signed.as_bytes())
                    .expect("sign test token")
                    .as_ref()
            )
        ),
    )?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("https://{}", listener.local_addr()?);
    let cell = ruca_relay_edge::Cell::new(
        &dir.join("edge"),
        origin.clone(),
        "us-central1".into(),
        &jwks,
        Some("fixture".into()),
        "relay".into(),
        &[],
    )?;
    let cert = CertificateDer::from_pem_file(dir.join("server.pem"))?;
    let key = PrivateKeyDer::from_pem_file(dir.join("server.key"))?;
    let tls = TlsAcceptor::from(Arc::new(
        ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)?,
    ));
    let (stop, rx) = watch::channel(());
    let server = tokio::spawn(ruca_relay_edge::serve(listener, cell, Some(tls), false, rx));
    let store = Store::new(dir.join("home"));
    let repo = dir.join("sample");
    fs::create_dir(&repo)?;
    store.add_as(&repo, ProjectKind::Folder)?;
    let link = dir.join("paired.link");
    let start = |new_link: bool| -> Result<Process> {
        let mut cmd = Command::new(HOST);
        cmd.env("RUCA_HOME", dir.join("home"))
            .arg("--identity-file")
            .arg(&db)
            .arg("--relay-director")
            .arg(&origin)
            .args(["--relay-region", "asia-east2"])
            .arg("--relay-token-file")
            .arg(&jwt);
        if new_link {
            cmd.arg("--mobile-pairing-file").arg(&link);
        }
        Ok(Process(cmd.spawn()?))
    };
    let mut host = start(true)?;
    let until = Instant::now() + Duration::from_secs(15);
    while !link.is_file() {
        ensure!(
            host.0.try_wait()?.is_none() && Instant::now() < until,
            "Host failed to publish relay invite"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let link = fs::read_to_string(&link)?;
    let pending = MobileProfile::prepare(&link)?;
    assert!(pending.uses_relay());
    let pending_json = serde_json::to_string(&pending)?;
    let mut session = pending.finish().await.context("Install relay credential")?;
    let projects = session.inspect(Query::Repositories).await?;
    assert_eq!(projects["result"]["repos"][0]["displayName"], "sample");
    assert!(
        ruca_remote::relay::inspect(&link, Query::Status)
            .await
            .is_err()
    );
    let restored: MobileProfile = serde_json::from_str(&pending_json)?;
    session = restored
        .finish()
        .await
        .context("Recover interrupted acknowledgement")?;
    let persisted = serde_json::to_string(&session)?;
    // A cached route can predate the director's current assignment. Reuse the same durable
    // device secret and pinned host identity while resolving a stale cached origin.
    let mut saved: Value = serde_json::from_str(&persisted)?;
    let mut saved_offer: Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(saved["code"].as_str().unwrap())?)?;
    saved_offer["relay"]["cellUrl"] = json!("https://127.0.0.1:1");
    saved_offer["relay"]["assignmentEpoch"] = json!(0);
    saved["code"] = json!(URL_SAFE_NO_PAD.encode(serde_json::to_vec(&saved_offer)?));
    let old_route: MobileProfile = serde_json::from_value(saved.clone())?;
    assert_eq!(
        old_route.inspect(Query::Repositories).await?["result"]["repos"][0]["displayName"],
        "sample"
    );
    saved_offer["relay"]["assignmentEpoch"] = json!(2);
    saved["code"] = json!(URL_SAFE_NO_PAD.encode(serde_json::to_vec(&saved_offer)?));
    assert!(
        serde_json::from_value::<MobileProfile>(saved)?
            .inspect(Query::Status)
            .await
            .is_err()
    );
    let status = session.inspect(Query::Status).await?;
    let device = status["result"]["pairedDeviceId"]
        .as_str()
        .context("Missing mobile device")?;
    drop(host);
    let _host = start(false)?;
    let until = Instant::now() + Duration::from_secs(15);
    let stored: MobileProfile = serde_json::from_str(&persisted)?;
    loop {
        if let Ok(result) = stored.inspect(Query::Worktrees).await {
            assert_eq!(result["result"]["totalCount"], 1);
            break;
        }
        ensure!(
            Instant::now() < until,
            "Host could not resume after restart"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let revoke = Command::new(HOST)
        .arg("--identity-file")
        .arg(&db)
        .args(["revoke", device])
        .status()?;
    assert!(revoke.success());
    assert!(stored.inspect(Query::Status).await.is_err());
    drop(stop);
    server.await??;
    Ok(())
}

#[path = "relayed/hosted_accounts.rs"]
mod hosted_accounts;
