use base64::{Engine, engine::general_purpose::STANDARD};
use libsodium_rs::crypto_box;
use ring::hmac;
use ruca_push_contract::*;
use serde_json::{Value, from_value, json, to_value};

#[test]
fn golden_host_proof_matches_the_gateway_and_desktop() {
    let v: Value =
        serde_json::from_str(include_str!("fixtures/push-host-proof-vector.json")).unwrap();
    let word = |k: &str| v[k].as_str().unwrap();
    let decode = |s: &str| STANDARD.decode(s).unwrap();
    let challenge: PushHostChallengeResponse = from_value(v["challenge"].clone()).unwrap();
    let public = decode(word("hostPublicKeyB64")).try_into().unwrap();
    let ephemeral = decode(challenge.gateway_ephemeral_public_key_b64.as_str())
        .try_into()
        .unwrap();
    let nonce = decode(challenge.nonce_b64.as_str()).try_into().unwrap();
    let secret = decode(word("challengeSecretB64")).try_into().unwrap();
    let fields = PushHostProofTranscriptInput {
        gateway_origin: word("gatewayOrigin"),
        gateway_ephemeral_public_key: &ephemeral,
        challenge_nonce: &nonce,
        challenge_id: challenge.challenge_id.as_str(),
        issued_at: v["issuedAt"].as_u64().unwrap(),
        expires_at: challenge.expires_at.get(),
        host_fingerprint: word("hostFingerprint"),
        host_public_key: &public,
    };
    let transcript = build_push_host_proof_transcript(&fields).unwrap();
    assert_eq!(transcript, decode(word("transcriptB64")));
    libsodium_rs::ensure_init().unwrap();
    let plaintext = crypto_box::open(
        &decode(challenge.ciphertext_b64.as_str()),
        &crypto_box::Nonce::from_bytes_exact(nonce),
        &crypto_box::PublicKey::from_bytes(&ephemeral).unwrap(),
        &crypto_box::SecretKey::from_bytes(&decode(word("hostSecretKeyB64"))).unwrap(),
    )
    .unwrap();
    assert_eq!(
        build_push_host_challenge_plaintext(&transcript, &secret).unwrap(),
        plaintext
    );
    let proof = hmac::sign(
        &hmac::Key::new(hmac::HMAC_SHA256, &secret),
        &build_push_host_proof_mac_input(&transcript),
    );
    assert_eq!(
        STANDARD.encode(proof),
        "2Nh9zDL6YwmjYRFXcaAxYXA4tChm37/XZNR3ilucdsQ="
    );
}

fn notification() -> Value {
    json!({"notificationSeq":0, "notificationEpoch":"epoch","source":"agent-task-complete",
       "agentState":null,"title":"작업 완료","body":""})
}

#[test]
fn device_and_host_messages_reject_invalid_shapes() {
    let mut d =
        json!({"v":1.0,"deviceId":"d","platform":"ios","token":"0F","apnsEnvironment":"sandbox"});
    assert!(from_value::<PushDeviceRegistrationRequest>(d.clone()).is_ok());
    d["token"] = json!("abc");
    assert!(from_value::<PushDeviceRegistrationRequest>(d.clone()).is_err());
    d["platform"] = json!("android");
    d["token"] = json!("A:".repeat(16));
    assert!(from_value::<PushDeviceRegistrationRequest>(d.clone()).is_err());
    d["apnsEnvironment"] = Value::Null;
    assert!(from_value::<PushDeviceRegistrationRequest>(d.clone()).is_err());
    d.as_object_mut().unwrap().remove("apnsEnvironment");
    assert!(from_value::<PushDeviceRegistrationRequest>(d.clone()).is_ok());
    d["platform"] = json!({"android":null});
    assert!(from_value::<PushDeviceRegistrationRequest>(d).is_err());
    let mut chall = json!({"v":1,"hostPublicKeyB64":format!("{}=", "A".repeat(43))});
    assert!(from_value::<PushHostChallengeRequest>(chall.clone()).is_ok());
    chall["extra"] = Value::Null;
    assert!(from_value::<PushHostChallengeRequest>(chall).is_err());
    assert!(
        from_value::<PushHostChallengeRequest>(json!([1, format!("{}=", "A".repeat(43))])).is_err()
    );
    assert!(from_value::<EpochMs>(json!(9007199254740992u64)).is_err());
    assert!(from_value::<EpochMs>(json!(1.5)).is_err());
    assert!(from_value::<BoundedCiphertext>(json!("AB==")).is_ok());
    assert!(from_value::<BoundedCiphertext>(json!("A===")).is_err());
}

#[test]
fn notification_field_relationships_and_unicode_budgets() {
    let ok = |n: Value| from_value::<PushNotification>(n).is_ok();
    let n = notification();
    assert!(ok(n.clone()));
    let mut missing = n.clone();
    missing.as_object_mut().unwrap().remove("agentState");
    assert!(!ok(missing));
    for (key, val) in [
        ("sound", Value::Null),
        ("unexpected", Value::Null),
        ("badge", json!(0)),
        ("kind", json!("dismiss")),
        ("kind", json!("badge")),
        ("notificationId", json!("알림")),
        ("title", json!("🐳".repeat(41))),
        ("executionHost", json!("runtime:bad\u{feff}id")),
    ] {
        let mut invalid = n.clone();
        invalid[key] = val;
        assert!(!ok(invalid), "{key}");
    }
    let mut sized = n.clone();
    sized["title"] = json!("🐳".repeat(40));
    sized["worktreeId"] = json!("x".repeat(1900));
    sized["paneKey"] = json!("x");
    let needed = 3001 - serde_json::to_vec(&sized).unwrap().len();
    sized["paneKey"] = json!("x".repeat(needed));
    assert!(ok(sized.clone()));
    sized["paneKey"] = json!("x".repeat(needed + 1));
    assert!(!ok(sized));
    let mut badge = n;
    badge["kind"] = json!("badge");
    badge["badge"] = json!(99999);
    assert!(ok(badge.clone()));
    badge["badge"] = json!(100000);
    assert!(!ok(badge));
}

#[test]
fn send_dedupes_in_order_after_checking_recipient_limit() {
    let mut send = json!({"v":1,"registrationIds":["b","a","b"],"notification":notification()});
    let msg: PushSendRequest = from_value(send.clone()).unwrap();
    assert_eq!(to_value(msg).unwrap()["registrationIds"], json!(["b", "a"]));
    send["registrationIds"] = json!(vec!["b"; 21]);
    assert!(from_value::<PushSendRequest>(send).is_err());
}
