use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use reqwest::Client;
use ring::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, Ed25519KeyPair, KeyPair},
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader},
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const SOURCE: &str = "https://source.relay.test";
const COMMIT: &str = "1234567890123456789012345678901234567890";
const EDGE: &str = env!("CARGO_BIN_EXE_ruca-relay-edge");
const BROKER: &str = env!("CARGO_BIN_EXE_ruca-relay-fence-broker");

struct Process {
    child: Child,
    url: String,
}
impl Process {
    fn start(mut cmd: Command) -> Result<Self> {
        let mut child = cmd.stdout(Stdio::piped()).spawn()?;
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut line)?;
        if line.is_empty() {
            let status = child.wait()?;
            anyhow::bail!("service exited {status}")
        }
        let port = serde_json::from_str::<Value>(&line)?["port"]
            .as_u64()
            .context("missing port")?;
        Ok(Self {
            child,
            url: format!("http://127.0.0.1:{port}"),
        })
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
fn base(binary: &str) -> Command {
    let mut c = Command::new(binary);
    c.env_clear().env("HOST", "127.0.0.1").env("PORT", "0");
    // Keep the Windows loader environment available to Winsock.
    #[cfg(windows)]
    if let Some(root) = std::env::var_os("SystemRoot") {
        c.env("SystemRoot", root);
    }
    c
}
fn edge(dir: &Path, jwks: &Path, key: &Path) -> Command {
    let mut c = base(EDGE);
    c.env("ORCA_RELAY_CELL_URL", SOURCE)
        .env("ORCA_RELAY_JWKS_FILE", jwks)
        .env("RELAY_JWT_AUDIENCE", "relay")
        .env("ORCA_RELAY_DIRECTOR_KEY_FILE", key)
        .env("ORCA_RELAY_DATA_DIR", dir);
    c
}
fn broker(dir: &Path, origin: &str, key: &Path, jwks: &Path) -> Command {
    let mut c = base(BROKER);
    c.env("ORCA_RELAY_FENCE_SOURCE_DATA_DIR", dir)
        .env("ORCA_RELAY_FENCE_SOURCE_CELL_ID", "source")
        .env("ORCA_RELAY_FENCE_SOURCE_ORIGIN", origin)
        .env("ORCA_RELAY_FENCE_IMAGE_COMMIT", COMMIT)
        .env("ORCA_RELAY_FENCE_TARGET_CELL_IDS", "east,west")
        .env("ORCA_RELAY_FENCE_JWKS_FILE", jwks)
        .env("ORCA_RELAY_FENCE_SIGNING_KEY_FILE", key)
        .env("ORCA_RELAY_FENCE_REQUEST_AUDIENCE", "private-fence")
        .env("ORCA_RELAY_FENCE_REQUEST_SUBJECT", "authorized-operator")
        .env("ORCA_RELAY_FENCE_REQUEST_ISSUER", "test-operator-issuer");
    c
}
fn jwt(key: &EcdsaKeyPair, claims: &Value) -> String {
    let data = format!(
        "{}.{}",
        B64.encode(br#"{"alg":"ES256","kid":"operator"}"#),
        B64.encode(serde_json::to_vec(claims).unwrap())
    );
    let signature = key.sign(&SystemRandom::new(), data.as_bytes()).unwrap();
    format!("{data}.{}", B64.encode(signature.as_ref()))
}
async fn post(
    client: &Client,
    server: &Process,
    token: &str,
    body: &Value,
) -> Result<(u16, Value)> {
    let res = client
        .post(format!("{}/v1/fence-source", server.url))
        .bearer_auth(token)
        .json(body)
        .send()
        .await?;
    Ok((res.status().as_u16(), res.json().await?))
}
#[tokio::test]
async fn only_a_stopped_pinned_cell_can_be_fenced_and_the_signed_receipt_survives_restart()
-> Result<()> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let temp = tempfile::tempdir()?;
    let directory = temp.path().join("cell");
    let jwks = temp.path().join("operator.jwks");
    let signer = temp.path().join("receipt.key");
    let director = temp.path().join("cell.key");
    let rng = SystemRandom::new();
    let der = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
    let operator =
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, der.as_ref(), &rng).unwrap();
    let q = operator.public_key().as_ref();
    fs::write(
        &jwks,
        serde_json::to_vec(
            &json!({"keys":[{"kid":"operator","kty":"EC","crv":"P-256","x":B64.encode(&q[1..33]),"y":B64.encode(&q[33..])}]}),
        )?,
    )?;
    fs::write(&director, "ab".repeat(32))?;
    fs::write(
        &signer,
        Ed25519KeyPair::generate_pkcs8(&rng).unwrap().as_ref(),
    )?;
    let public = temp.path().join("public");
    let key_output = Command::new(BROKER)
        .arg("public-key")
        .arg(&signer)
        .output()?;
    ensure!(key_output.status.success());
    fs::write(&public, key_output.stdout)?;

    let cell = Process::start(edge(&directory, &jwks, &director))?;
    let server = Process::start(broker(&directory, SOURCE, &signer, &jwks))?;
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let claims = json!({"sub":"authorized-operator","iss":"test-operator-issuer","aud":"private-fence","iat":now,"exp":now+120});
    let token = jwt(&operator, &claims);
    let request = json!({"v":1,"operationId":"retire_123","fenceCommit":COMMIT,"targetCellIds":["west","east"],"confirmation":"FENCE_SOURCE"});
    for (field, value) in [
        ("sub", json!("other")),
        ("iss", json!("else")),
        ("aud", json!("relay")),
        ("iat", json!(now - 700)),
        ("exp", json!(now - 10)),
    ] {
        let mut invalid = claims.clone();
        invalid[field] = value;
        assert_eq!(
            post(&client, &server, &jwt(&operator, &invalid), &request)
                .await?
                .0,
            401
        );
    }
    let mut invalid = request.clone();
    invalid["targetCellIds"] = json!(["unconfigured"]);
    assert_eq!(post(&client, &server, &token, &invalid).await?.0, 400);
    invalid = request.clone();
    invalid["fenceCommit"] = json!("0".repeat(40));
    assert_eq!(post(&client, &server, &token, &invalid).await?.0, 409);
    assert_eq!(
        post(&client, &server, &token, &request).await?,
        (409, json!({"error":"source_in_use"}))
    );
    assert!(
        client
            .get(format!("{}/health", cell.url))
            .send()
            .await?
            .status()
            .is_success()
    );
    drop(cell);
    let wrong = Process::start(broker(
        &directory,
        "https://other.relay.test",
        &signer,
        &jwks,
    ))?;
    assert_eq!(
        post(&client, &wrong, &token, &request).await?,
        (409, json!({"error":"source_identity_mismatch"}))
    );
    drop(wrong);

    let (status, receipt) = post(&client, &server, &token, &request).await?;
    assert_eq!(status, 200);
    let file = temp.path().join("receipt");
    fs::write(&file, serde_json::to_vec(&receipt)?)?;
    let verify = || {
        Command::new(BROKER)
            .arg("verify-proof")
            .arg(&public)
            .arg(&file)
            .output()
    };
    let output = verify()?;
    assert!(output.status.success());
    let payload: Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(payload["sourceOrigin"], SOURCE);
    assert_eq!(payload["targetCellIds"], json!(["east", "west"]));
    let target_dir = temp.path().join("west");
    let director_dir = temp.path().join("director");
    let inventory = temp.path().join("cells.json");
    let target_key = temp.path().join("west.key");
    fs::write(&target_key, "ce".repeat(32))?;
    let target_origin = "https://west.relay.test";
    let director_origin = "https://director.relay.test";
    fs::write(
        &inventory,
        serde_json::to_vec(&json!([
            {"cellUrl":SOURCE,"cellId":"source","region":"us-central1","probeOrigin":"https://us.director.relay.test","keyFile":"cell.key","draining":true},
            {"cellUrl":target_origin,"cellId":"west","region":"asia-east2","probeOrigin":"https://asia.director.relay.test","keyFile":"west.key"}
        ]))?,
    )?;
    let mut target_cmd = edge(&target_dir, &jwks, &target_key);
    target_cmd.env("ORCA_RELAY_CELL_URL", target_origin);
    drop(Process::start(target_cmd)?);
    let director_cmd = || {
        let mut c = edge(&director_dir, &jwks, &director);
        c.env_remove("ORCA_RELAY_DIRECTOR_KEY_FILE")
            .env("ORCA_RELAY_CELL_URL", director_origin)
            .env("ORCA_RELAY_CELLS_FILE", &inventory);
        c
    };
    let running = Process::start(director_cmd())?;
    let evacuate = || {
        director_cmd()
            .arg("evacuate")
            .arg(&directory)
            .arg(&target_dir)
            .arg("west")
            .arg(&public)
            .arg(&file)
            .output()
    };
    assert!(!evacuate()?.status.success());
    drop(running);
    for repeated in [false, true] {
        let result = evacuate()?;
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&result.stdout)?["alreadyCompleted"],
            repeated
        );
    }
    let mut tampered = receipt.clone();
    tampered["operationId"] = json!("other_operation");
    fs::write(&file, serde_json::to_vec(&tampered)?)?;
    assert!(!verify()?.status.success());
    let mut tampered = receipt.clone();
    let signature = tampered["proof"]
        .as_str()
        .unwrap()
        .rsplit_once('.')
        .unwrap()
        .0
        .to_owned();
    tampered["proof"] = json!(format!("{signature}.{}", B64.encode([0u8; 64])));
    fs::write(&file, serde_json::to_vec(&tampered)?)?;
    assert!(!verify()?.status.success());

    drop(server);
    fs::write(
        &signer,
        Ed25519KeyPair::generate_pkcs8(&rng).unwrap().as_ref(),
    )?;
    let server = Process::start(broker(&directory, SOURCE, &signer, &jwks))?;
    let mut replay = request.clone();
    replay["targetCellIds"] = json!(["east", "west"]);
    assert_eq!(
        post(&client, &server, &token, &replay).await?,
        (200, receipt)
    );
    replay["operationId"] = json!("different-op");
    assert_eq!(
        post(&client, &server, &token, &replay).await?,
        (409, json!({"error":"source_already_fenced"}))
    );
    let blocked = edge(&directory, &jwks, &director).output()?;
    assert!(
        !blocked.status.success() && String::from_utf8(blocked.stderr)?.contains("durably fenced")
    );
    Ok(())
}
