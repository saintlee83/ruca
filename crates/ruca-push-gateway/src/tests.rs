use super::*;
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use libsodium_rs::crypto_box;
use reqwest::Client;
use ring::{digest, hmac};
use ruca_push_contract::{
    PushHostChallengeResponse, PushHostProofTranscriptInput, build_push_host_challenge_plaintext,
    build_push_host_proof_mac_input, build_push_host_proof_transcript,
};
use tempfile::tempdir;

async fn auth(client: &Client, base: &str, keys: &crypto_box::KeyPair) -> Result<String> {
    let challenge: PushHostChallengeResponse = client
        .post(format!("{base}/v1/host/challenge"))
        .json(&json!({"v":1,"hostPublicKeyB64":STANDARD.encode(keys.public_key.as_bytes())}))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let expiry = challenge.expires_at.get();
    let ephemeral: [u8; 32] = STANDARD
        .decode(challenge.gateway_ephemeral_public_key_b64.as_str())?
        .try_into()
        .unwrap();
    let nonce = STANDARD
        .decode(challenge.nonce_b64.as_str())?
        .try_into()
        .unwrap();
    let plaintext = crypto_box::open(
        &STANDARD.decode(challenge.ciphertext_b64.as_str())?,
        &crypto_box::Nonce::from_bytes_exact(nonce),
        &crypto_box::PublicKey::from_bytes(&ephemeral)?,
        &keys.secret_key,
    )?;
    let fingerprint =
        URL_SAFE_NO_PAD.encode(digest::digest(&digest::SHA256, keys.public_key.as_bytes()));
    let transcript = build_push_host_proof_transcript(&PushHostProofTranscriptInput {
        gateway_origin: base,
        gateway_ephemeral_public_key: &ephemeral,
        challenge_nonce: &nonce,
        challenge_id: challenge.challenge_id.as_str(),
        issued_at: expiry - CHALLENGE_TTL_MS,
        expires_at: expiry,
        host_fingerprint: &fingerprint[..16],
        host_public_key: keys.public_key.as_bytes(),
    })?;
    let secret = plaintext[plaintext.len() - 32..].try_into().unwrap();
    assert_eq!(
        plaintext,
        build_push_host_challenge_plaintext(&transcript, &secret)?
    );
    let proof = hmac::sign(
        &hmac::Key::new(hmac::HMAC_SHA256, &secret),
        &build_push_host_proof_mac_input(&transcript),
    );
    let body =
        json!({"v":1,"challengeId":challenge.challenge_id,"proofB64":STANDARD.encode(proof)});
    let session = client.post(format!("{base}/v1/host/session"));
    let issued: Value = session
        .try_clone()
        .unwrap()
        .json(&body)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(session.json(&body).send().await?.status(), 401);
    assert_eq!(issued["hostFingerprint"], fingerprint[..16]);
    Ok(issued["sessionToken"].as_str().unwrap().into())
}

#[tokio::test]
async fn real_host_proof_owned_registration_and_mock_deliveries() -> Result<()> {
    timeout(Duration::from_secs(15), roundtrip()).await?
}
async fn roundtrip() -> Result<()> {
    let dir = tempdir()?;
    let provider = TcpListener::bind(("127.0.0.1", 0)).await?;
    let mock = format!("http://{}", provider.local_addr()?);
    let (observed, mut deliveries) = tokio::sync::mpsc::channel(16);
    let mock_task = tokio::spawn(async move {
        while let Ok((socket, _)) = provider.accept().await {
            let observed = observed.clone();
            tokio::spawn(async move {
                let service = service_fn(move |r: Request<Incoming>| {
                    let observed = observed.clone();
                    async move {
                        let (parts, body) = r.into_parts();
                        let received: Value =
                            serde_json::from_slice(&body.collect().await.unwrap().to_bytes())
                                .unwrap();
                        let _ = observed.send((parts, received)).await;
                        Ok::<_, Infallible>(Response::new(Full::new(Bytes::from_static(b"{}"))))
                    }
                });
                let _ = http1::Builder::new()
                    .serve_connection(TokioIo::new(socket), service)
                    .await;
            });
        }
    });
    let token = dir.path().join("oauth");
    std::fs::write(&token, "test-only")?;
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let base = format!("http://{}", listener.local_addr()?);
    let db = Store::open(dir.path())?;
    let gateway = Arc::new(Gateway {
        db,
        providers: Providers::local(&mock, token),
        origin: base.clone(),
        validate: false,
        quotas: Mutex::default(),
        wake: Notify::new(),
    });
    let (stop, shutdown) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(serve(listener, gateway, async {
        let _ = shutdown.await;
    }));
    let http = Client::builder().no_proxy().build()?;
    let keys = crypto_box::KeyPair::generate();
    let bearer = auth(&http, &base, &keys).await?;
    let devices = format!("{base}/v1/devices");
    let register = |device: Value| http.post(&devices).bearer_auth(&bearer).json(&device);
    let fcm = json!({"v":1,"platform":"android","deviceId":"pixel","token":"z".repeat(32)});
    let ios =
        json!({"v":1,"platform":"ios","deviceId":"ios","token":"beef","apnsEnvironment":"sandbox"});
    let fid = register(fcm.clone())
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?["registrationId"]
        .as_str()
        .unwrap()
        .to_string();
    let iid = register(ios)
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?["registrationId"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        register(fcm).send().await?.json::<Value>().await?["registrationId"],
        fid
    );
    let other = auth(&http, &base, &crypto_box::KeyPair::generate()).await?;
    assert_eq!(
        http.delete(format!("{devices}/{fid}"))
            .bearer_auth(&other)
            .send()
            .await?
            .status(),
        404
    );
    let send = json!({"v":1,"registrationIds":[fid,iid,fid],"notification":{"notificationEpoch":"epoch","notificationSeq":7,"source":"terminal-bell","agentState":null,"title":"test message","body":"local only","sound":false}});
    let post = |token: &str| {
        http.post(format!("{base}/v1/send"))
            .bearer_auth(token)
            .json(&send)
    };
    let denied = post(&other).send().await?.json::<Value>().await?;
    assert_eq!(denied["results"][0]["status"], "error");
    for _ in 0..2 {
        let accepted = post(&bearer)
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await?;
        assert_eq!(
            accepted["results"],
            json!([{"registrationId":fid,"status":"queued"},{"registrationId":iid,"status":"queued"}])
        );
    }
    let (fcm, android) = deliveries.recv().await.unwrap();
    assert_eq!(fcm.uri.path(), "/v1/projects/test-project/messages:send");
    assert_eq!(fcm.headers["authorization"], "Bearer test-only");
    assert_eq!(
        android["message"]["data"]["channelId"],
        "orca-desktop-silent"
    );
    let (apns, apple) = deliveries.recv().await.unwrap();
    assert_eq!(apns.uri.path(), "/3/device/beef");
    assert_eq!(apns.headers["apns-push-type"], "alert");
    assert_eq!(
        apns.headers["apns-collapse-id"],
        android["message"]["data"]["tag"].as_str().unwrap()
    );
    assert_eq!(
        apns.headers["authorization"].to_str()?.split('.').count(),
        3
    );
    assert_eq!(apple["aps"]["alert"]["title"], "test message");
    assert!(apple["aps"].get("sound").is_none());
    assert_eq!(
        http.post(format!("{base}/v1/host/challenge"))
            .body(vec![b' '; MAX_HTTP_BODY_BYTES + 1])
            .send()
            .await?
            .status(),
        413
    );
    assert_eq!(http.get(&devices).send().await?.status(), 401);
    let rotated = auth(&http, &base, &keys).await?;
    assert_eq!(
        http.get(&devices)
            .bearer_auth(&bearer)
            .send()
            .await?
            .status(),
        401
    );
    assert_eq!(
        http.delete(format!("{devices}/{fid}"))
            .bearer_auth(&rotated)
            .send()
            .await?
            .status(),
        204
    );
    stop.send(()).unwrap();
    task.await??;
    mock_task.abort();
    let resumed = Store::open(dir.path())?;
    let host = resumed.authenticate(&rotated)?;
    assert_eq!(resumed.list(&host)?["devices"].as_array().unwrap().len(), 1);
    // Identical submissions generated one durable event and exactly two delivery attempts.
    assert!(deliveries.try_recv().is_err());
    assert!(resumed.next()?.is_none());
    Ok(())
}

#[test]
fn restart_replays_pending_jobs_and_rejects_stale_dead_token_results() -> Result<()> {
    let dir = tempdir()?;
    let register = |token: &str| {
        serde_json::from_value(
            json!({"v":1,"platform":"ios","deviceId":"phone","token":token,"apnsEnvironment":"sandbox"}),
        )
    };
    let store = Store::open(dir.path())?;
    let id = store.register("host", register("aa")?)?["registrationId"]
        .as_str()
        .unwrap()
        .to_owned();
    let request = json!({"v":1,"registrationIds":[id],"notification":{"source":"plugin","notificationSeq":42,"notificationEpoch":"day","agentState":null,"title":"queued","body":""}});
    store.enqueue("host", serde_json::from_value(request.clone())?)?;
    drop(store);
    let restored = Store::open(dir.path())?;
    let pending = restored.next()?.unwrap();
    assert_eq!(pending.token, "aa");
    let new_id = restored.register("host", register("bb")?)?;
    assert_eq!(new_id["registrationId"], id);
    restored.finish(&pending, db::Outcome::Dead)?;
    assert_eq!(restored.list("host")?["devices"][0]["dead"], false);
    restored.enqueue("host", serde_json::from_value(request.clone())?)?;
    assert!(restored.next()?.is_none());
    let mut conflict = request;
    conflict["notification"]["title"] = "different".into();
    assert_eq!(
        restored.enqueue("host", serde_json::from_value(conflict)?)?["results"][0]["status"],
        "error"
    );
    Ok(())
}

#[test]
fn alert_resets_an_icon_after_all_recorded_badge_shares_lapse() -> Result<()> {
    let dir = tempdir()?;
    let store = Store::open(dir.path())?;
    let enroll = |host: &str| -> Result<String> {
        let request = serde_json::from_value(
            json!({"v":1,"deviceId":"phone","platform":"ios","token":"aa","apnsEnvironment":"sandbox"}),
        )?;
        Ok(store.register(host, request)?["registrationId"]
            .as_str()
            .unwrap()
            .into())
    };
    let previous = enroll("old")?;
    let current = enroll("current")?;
    let db = rusqlite::Connection::open(dir.path().join("gateway.sqlite3"))?;
    db.execute(
        "UPDATE devices SET badge=8,badge_at=1,updated=1 WHERE id=?",
        [previous],
    )?;
    let request = serde_json::from_value(
        json!({"v":1,"registrationIds":[current],"notification":{"source":"plugin","notificationSeq":1,"notificationEpoch":"day","agentState":null,"title":"update","body":""}}),
    )?;
    store.enqueue("current", request)?;
    assert_eq!(store.next()?.unwrap().badge, Some(0));
    Ok(())
}
