use super::*;
use auth::{Claims, Transcript};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::{SinkExt, StreamExt};
use libsodium_rs::crypto_box;
use ring::{
    hmac,
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair},
};
use ruca_transport::paired::{self, Transport};
use tokio::net::TcpStream;
use tokio_tungstenite::{
    MaybeTlsStream, connect_async,
    tungstenite::{Message, client::IntoClientRequest},
};

type Client = WebSocketStream<MaybeTlsStream<TcpStream>>;
struct Issuer {
    sign: EcdsaKeyPair,
    jwks: String,
}
impl Issuer {
    fn new() -> Self {
        let rng = SystemRandom::new();
        let pk = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let sign =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pk.as_ref(), &rng).unwrap();
        let key = sign.public_key().as_ref();
        let jwks=json!({"keys":[{"kty":"EC","kid":"test","crv":"P-256","use":"sig","alg":"ES256","x":URL_SAFE_NO_PAD.encode(&key[1..33]),"y":URL_SAFE_NO_PAD.encode(&key[33..])}]}).to_string();
        Self { sign, jwks }
    }
    fn jwt(&self, claims: &Value) -> String {
        let head = URL_SAFE_NO_PAD.encode(br#"{"alg":"ES256","kid":"test"}"#);
        let data = format!("{head}.{}", URL_SAFE_NO_PAD.encode(claims.to_string()));
        let sig = self
            .sign
            .sign(&SystemRandom::new(), data.as_bytes())
            .unwrap();
        format!("{data}.{}", URL_SAFE_NO_PAD.encode(sig.as_ref()))
    }
}
async fn message(ws: &mut Client) -> Result<Message> {
    Ok(timeout(Duration::from_secs(4), ws.next())
        .await?
        .context("missing frame")??)
}
async fn read(ws: &mut Client) -> Result<Value> {
    Ok(serde_json::from_str(message(ws).await?.to_text()?)?)
}
async fn write(ws: &mut Client, v: Value) -> Result<()> {
    ws.send(Message::Text(v.to_string().into())).await?;
    Ok(())
}
async fn ws(addr: &str, route: &str, bearer: Option<&str>) -> Result<Client> {
    let mut req = format!("ws://{addr}{route}").into_client_request()?;
    if let Some(b) = bearer {
        req.headers_mut()
            .insert("authorization", format!("Bearer {b}").parse()?);
    }
    Ok(connect_async(req).await?.0)
}
const ORIGIN: &str = "https://relay.onorca.dev";
async fn hello(
    addr: &str,
    jwt: &str,
    c: &Claims,
    keys: &crypto_box::KeyPair,
    prior: Option<&Value>,
) -> Result<(Client, Value)> {
    let socket = ws(addr, "/v1/host/control", Some(jwt)).await?;
    hello_on(socket, ORIGIN, c, keys, prior, 1).await
}
async fn hello_on(
    mut ws: Client,
    origin: &str,
    c: &Claims,
    keys: &crypto_box::KeyPair,
    prior: Option<&Value>,
    epoch: i64,
) -> Result<(Client, Value)> {
    let mut hello = json!({"type":"host-hello","v":1,"relayHostId":c.host,"assignmentEpoch":epoch,"hostPublicKeyB64":STANDARD.encode(keys.public_key.as_bytes()),"appVersion":"test"});
    if let Some(prior) = prior {
        hello["previousGeneration"] = prior["generation"].clone();
        hello["controlResumeSecret"] = prior["controlResumeSecret"].clone()
    }
    write(&mut ws, hello).await?;
    let ch = read(&mut ws).await?;
    assert_eq!(ch["type"], "host-challenge");
    let nonce = STANDARD
        .decode(ch["nonceB64"].as_str().unwrap())?
        .try_into()
        .unwrap();
    let eph = STANDARD.decode(ch["relayEphemeralPublicKeyB64"].as_str().unwrap())?;
    let plain = crypto_box::open(
        &STANDARD.decode(ch["ciphertextB64"].as_str().unwrap())?,
        &crypto_box::Nonce::from_bytes_exact(nonce),
        &crypto_box::PublicKey::from_bytes(&eph)?,
        &keys.secret_key,
    )?;
    let expires = ch["expiresAt"].as_i64().unwrap();
    let transcript = Transcript {
        origin,
        ephemeral: &eph,
        nonce: &nonce,
        id: ch["challengeId"].as_str().unwrap(),
        issued: expires - 10000,
        expires,
        claims: c,
        host_key: keys.public_key.as_bytes(),
        epoch,
        previous: prior.and_then(|p| p["generation"].as_i64()),
        resume: prior.is_some(),
    }
    .bytes();
    let bytes = plain
        .strip_prefix(b"orca-relay-host-challenge/v1\0")
        .unwrap();
    assert_eq!(&bytes[..4], &(transcript.len() as u32).to_be_bytes());
    assert_eq!(&bytes[4..bytes.len() - 32], transcript);
    let mut mac = hmac::Context::with_key(&hmac::Key::new(
        hmac::HMAC_SHA256,
        &bytes[bytes.len() - 32..],
    ));
    mac.update(b"orca-relay-host-proof/v1\0ack\0");
    mac.update(&transcript);
    write(&mut ws,json!({"type":"host-challenge-ack","challengeId":ch["challengeId"],"proofB64":STANDARD.encode(mac.sign().as_ref())})).await?;
    let ack = read(&mut ws).await?;
    assert_eq!(ack["type"], "host-hello-ack");
    Ok((ws, ack))
}
async fn phone(addr: &str, id: &str, credential: &str) -> Result<Client> {
    let mut ws = ws(addr, &format!("/v1/connect/{id}"), None).await?;
    write(
        &mut ws,
        json!({"type":"relay-auth","v":1,"mode":"connect","credential":credential}),
    )
    .await?;
    Ok(ws)
}
async fn data(addr: &str, open: &Value, generation: &Value, ticket: &Value) -> Result<Client> {
    let mut ws = ws(
        addr,
        &format!("/v1/host/data/{}", open["connId"].as_str().unwrap()),
        None,
    )
    .await?;
    write(
        &mut ws,
        json!({"type":"host-data-auth","v":1,"connTicket":ticket,"generation":generation}),
    )
    .await?;
    Ok(ws)
}
#[tokio::test]
async fn authenticated_director_pair_resume_and_revoke() -> Result<()> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let dir = tempfile::tempdir()?;
    let issuer = Issuer::new();
    let cell = Cell::new(
        dir.path(),
        ORIGIN.into(),
        "us-central1".into(),
        &issuer.jwks,
        Some("issuer".into()),
        "orca".into(),
        &[],
    )?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?.to_string();
    let director = TcpListener::bind("127.0.0.1:0").await?;
    let dir_addr = director.local_addr()?.to_string();
    let (stop, rx) = watch::channel(());
    let cell_server = tokio::spawn(serve(listener, cell.clone(), None, false, rx.clone()));
    let dir_server = tokio::spawn(serve(director, cell.clone(), None, true, rx));
    let keys = crypto_box::KeyPair::generate();
    let host_id = &hash(keys.public_key.as_bytes())[..16];
    let claims = json!({"sub":"user","prof":"profile","org":"org","relayHostId":host_id,"purpose":"host-control","exp":millis()/1000+300,"iss":"issuer","aud":"orca"});
    let jwt = issuer.jwt(&claims);
    let c: Claims = serde_json::from_value(claims.clone())?;
    let http = reqwest::Client::builder().no_proxy().build()?;
    let assign = |token: &str, id: &str| {
        http.post(format!("http://{dir_addr}/v1/assign"))
            .bearer_auth(token)
            .json(&json!({"v":1,"relayHostId":id}))
    };
    assert_eq!(
        assign(&Issuer::new().jwt(&claims), host_id)
            .send()
            .await?
            .status(),
        401
    );
    assert_eq!(assign(&jwt, "abcdefghijklmnop").send().await?.status(), 403);
    let assignment: Value = assign(&jwt, host_id)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(assignment["cellUrl"], ORIGIN);
    let mut refused_control = ws(&addr, "/v1/host/control", Some(&jwt)).await?;
    write(&mut refused_control,json!({"type":"host-hello","v":1,"relayHostId":host_id,"hostPublicKeyB64":STANDARD.encode(keys.public_key.as_bytes()),"assignmentEpoch":1,"appVersion":"test"})).await?;
    let challenge = read(&mut refused_control).await?;
    write(&mut refused_control,json!({"type":"host-challenge-ack","challengeId":challenge["challengeId"],"proofB64":STANDARD.encode([0;32])})).await?;
    assert!(
        matches!(message(&mut refused_control).await?,Message::Close(Some(frame)) if u16::from(frame.code)==4401)
    );
    let (mut control, ack) = hello(&addr, &jwt, &c, &keys, None).await?;
    let g = &ack["generation"];
    let mut refused = phone(&addr, host_id, &token()).await?;
    assert_eq!(
        read(&mut refused).await?,
        json!({"type":"relay-hello","ok":false,"code":4401})
    );
    write(
        &mut control,
        json!({"type":"invite-create","reqId":"i","relayDeviceId":"phone"}),
    )
    .await?;
    let invite = read(&mut control).await?;
    assert_eq!(invite["type"], "invite-created");
    let inviter = invite["inviteToken"].as_str().unwrap();
    let mut moved = phone(&dir_addr, host_id, inviter).await?;
    assert_eq!(
        read(&mut moved).await?,
        json!({"type":"relay-moved","v":1,"cellUrl":ORIGIN,"assignmentEpoch":1})
    );
    let mut mobile = phone(&addr, host_id, inviter).await?;
    let open = read(&mut control).await?;
    assert_eq!(open["kind"], "invite");
    let mut wrong = data(&addr, &open, g, &json!(token())).await?;
    assert!(
        matches!(message(&mut wrong).await?,Message::Close(Some(frame)) if u16::from(frame.code)==4401)
    );
    let mut desktop = data(&addr, &open, g, &open["connTicket"]).await?;
    assert_eq!(read(&mut mobile).await?["credentialKind"], "invite");
    let transport = Transport::Relay(host_id);
    let client_hello = paired::ClientHandshake::start(*keys.public_key.as_bytes(), transport)?;
    write(&mut mobile, client_hello.hello()).await?;
    let (ready, mut server_session) =
        paired::accept_hello(&read(&mut desktop).await?, &keys, transport)?;
    write(&mut desktop, ready).await?;
    let mut client_session = client_hello.accept_ready(&read(&mut mobile).await?)?;
    let cmd = client_session.seal_text("paired runtime request")?;
    mobile.send(Message::Text(cmd.into())).await?;
    assert_eq!(
        server_session.open_text(message(&mut desktop).await?.to_text()?)?,
        "paired runtime request"
    );
    let buffer = vec![37; 1024 * 1024 + 1];
    desktop
        .send(Message::Binary(server_session.seal_binary(&buffer)?.into()))
        .await?;
    assert_eq!(
        client_session.open_binary(&message(&mut mobile).await?.into_data())?,
        buffer
    );
    let (mut rebound, ack2) = hello(&addr, &jwt, &c, &keys, Some(&ack)).await?;
    assert_eq!(ack2["generation"], *g);
    assert_eq!(ack2["activeConnIds"], json!([open["connId"]]));
    let resume = token();
    let install = json!({"type":"device-credential-install","v":1,"reqId":"install1","relayDeviceId":"phone","newResumeTokenHash":hash(resume.as_bytes()),"authorization":{"mode":"relay-basis","basisConnId":open["connId"]}});
    write(&mut rebound, install.clone()).await?;
    let installed = read(&mut rebound).await?;
    assert_eq!(installed["type"], "device-credential-installed");
    write(&mut rebound, install).await?;
    assert_eq!(read(&mut rebound).await?, installed);
    write(&mut rebound,json!({"type":"device-credential-install-status","v":1,"reqId":"install1","relayDeviceId":"phone"})).await?;
    assert_eq!(read(&mut rebound).await?["state"], "committed");
    let resolve = || {
        http.post(format!("http://{dir_addr}/v1/resolve"))
            .json(&json!({"v":1,"relayHostId":host_id,"resumeToken":resume}))
    };
    let resolved: Value = resolve().send().await?.error_for_status()?.json().await?;
    assert_eq!(resolved["cellUrl"], ORIGIN);
    let mut used = phone(&dir_addr, host_id, inviter).await?;
    assert_eq!(read(&mut used).await?["code"], 4401);
    let mut mobile2 = phone(&addr, host_id, &resume).await?;
    let open2 = read(&mut rebound).await?;
    assert_eq!(open2["kind"], "resume");
    let _desktop2 = data(&addr, &open2, g, &open2["connTicket"]).await?;
    let resumed = read(&mut mobile2).await?;
    assert_eq!(resumed["credentialKind"], "resume");
    assert_eq!(resumed["acceptedAs"], "current");
    write(&mut rebound,json!({"type":"device-resume-confirm","v":1,"reqId":"confirm","basisConnId":open2["connId"]})).await?;
    assert_eq!(read(&mut rebound).await?["type"], "device-resume-confirmed");
    write(
        &mut rebound,
        json!({"type":"device-revoke","reqId":"revoke","relayDeviceId":"phone"}),
    )
    .await?;
    assert_eq!(read(&mut rebound).await?["type"], "device-revoked");
    assert_eq!(resolve().send().await?.status(), 401);
    assert!(
        matches!(message(&mut mobile2).await?,Message::Close(Some(frame)) if u16::from(frame.code)==4408)
    );
    drop(stop);
    cell_server.await??;
    dir_server.await??;
    Ok(())
}
#[test]
fn original_host_proof_vector_and_jwt_claim_checks() {
    let issuer = Issuer::new();
    let v = Verifier::new(&issuer.jwks, Some("issuer".into()), "aud".into()).unwrap();
    let claims = json!({"sub":"user-1","prof":"profile-1","org":"org-1","relayHostId":"abcdefghijklmnop","aud":["aud"],"iss":"issuer","purpose":"host-control","exp":millis()/1000+3600});
    let c = v.verify(&issuer.jwt(&claims)).unwrap();
    for (field, val) in [
        ("aud", json!("other")),
        ("iss", json!("other")),
        ("exp", json!(1)),
        ("nbf", json!(millis() / 1000 + 3600)),
        ("purpose", json!("other")),
    ] {
        let mut bad = claims.clone();
        bad[field] = val;
        assert!(v.verify(&issuer.jwt(&bad)).is_none())
    }
    let bytes = Transcript {
        origin: ORIGIN,
        ephemeral: &[1; 32],
        nonce: &[4; 24],
        id: "challenge-1",
        issued: 1700000000000,
        expires: 1700000010000,
        claims: &c,
        host_key: &[2; 32],
        epoch: 7,
        previous: Some(6),
        resume: true,
    }
    .bytes();
    assert_eq!(
        URL_SAFE_NO_PAD.encode(bytes),
        include_str!("../testdata/host-proof.b64").trim()
    );
}

#[test]
fn ingress_signature_matches_upstream_golden() {
    let keys = [hmac::Key::new(hmac::HMAC_SHA256, &[b's'; 40])];
    let golden = "v1 cn https://cn.relay.example 127.0.0.1 1700000000 QWu6oGbs82zZW_pWi187zkzzcRysbzoITIKNbFSVArA";
    assert_eq!(
        auth::ingress(golden, &keys, 1_700_000_000_000),
        Some(("https://cn.relay.example", "127.0.0.1".parse().unwrap()))
    );
    assert!(auth::ingress(golden, &keys, 1_700_000_120_001).is_none());
    assert!(
        auth::ingress(
            &golden.replace("127.0.0.1", "127.0.0.2"),
            &keys,
            1_700_000_000_000
        )
        .is_none()
    );
}

#[test]
fn store_restart_preserves_ownership_resume_family_and_control_fence() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let c: Claims = serde_json::from_value(
        json!({"sub":"one","prof":"p","relayHostId":"abcdefghijklmnop","purpose":"host-control","exp":9999999999i64,"aud":"aud"}),
    )?;
    let secret = token();
    let one = hash(token().as_bytes());
    let two = hash(token().as_bytes());
    let mut s = store::Store::open(dir.path())?;
    assert!(s.assign(&c.host, &c.sub)?);
    let g = s.activate(&c, &secret, false)?;
    let install = |req, hash, basis, expected| store::Install {
        req,
        device: "phone",
        new_hash: hash,
        expected,
        mode: "authenticated-direct",
        basis,
    };
    assert_eq!(
        s.install(&c.host, install("a", &one, "direct-a", None))?["currentVersion"],
        1
    );
    assert!(
        s.install(&c.host, install("b", &two, "direct-b", Some("mismatch")))
            .is_err()
    );
    assert_eq!(
        s.install(&c.host, install("b", &two, "direct-b", Some(&one)))?["currentVersion"],
        2
    );
    drop(s);
    let mut s = store::Store::open(dir.path())?;
    assert!(s.remembered(&c, Some(g), Some(&secret), millis())?);
    assert!(!s.remembered(&c, Some(g + 1), Some(&secret), millis())?);
    assert!(!s.remembered(&c, Some(g), Some(&token()), millis())?);
    assert_eq!(s.activate(&c, &secret, true)?, g);
    assert_eq!(
        s.resume(&c.host, &one)?.unwrap().hello()["acceptedAs"],
        "grace"
    );
    assert_eq!(
        s.resume(&c.host, &two)?.unwrap().hello()["acceptedCredentialVersion"],
        2
    );
    let mut other = c.clone();
    other.sub = "other".into();
    assert!(!s.assign(&other.host, &other.sub)?);
    assert_eq!(s.activate(&c, &token(), false)?, g + 1);
    assert!(!s.remembered(&c, Some(g), Some(&secret), millis())?);
    Ok(())
}

#[test]
#[cfg(unix)]
fn store_lock_ends_with_owner_even_when_a_descriptor_is_still_open() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("relay.lock");
    let file = std::fs::File::create(&path)?;
    let inherited = file.try_clone()?;
    let owner = store::StoreLock::acquire(file)?;
    assert!(store::Store::open(dir.path()).is_err());
    drop(owner);
    let restarted = store::Store::open(dir.path())?;
    drop(inherited);
    assert!(store::Store::open(dir.path()).is_err());
    drop(restarted);
    store::Store::open(dir.path())?;
    Ok(())
}

mod cluster;
