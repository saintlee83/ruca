use anyhow::Result;
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use futures_util::{SinkExt, StreamExt};
use orca_remote::{Offer, Query, inspect};
use orca_transport::paired::{KeyPair, Transport, accept_hello};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_tungstenite::{accept_async, tungstenite::Message};

fn link(wire: &Value) -> String {
    format!(
        "orca://pair?code={}",
        URL_SAFE_NO_PAD.encode(wire.to_string())
    )
}

#[tokio::test]
async fn authenticated_runtime_query_checks_the_transcript_and_correlates_replies() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let host = KeyPair::generate();
    let offer = link(
        &json!({"v":2, "scope":"runtime", "endpoint": format!("ws://{}",listener.local_addr()?),
        "publicKeyB64":STANDARD.encode(host.public_key.as_bytes()),"deviceToken":"test-only"}),
    );
    let peer = tokio::spawn(async move {
        let mut ws = accept_async(listener.accept().await?.0).await?;
        let hello = ws.next().await.unwrap()?.into_text()?;
        let (ready, mut channel) =
            accept_hello(&serde_json::from_str(&hello)?, &host, Transport::Direct)?;
        ws.send(Message::text(ready.to_string())).await?;
        let cipher = ws.next().await.unwrap()?.into_text()?;
        let auth: Value = serde_json::from_str(&channel.open_text(&cipher)?)?;
        let hash = channel.transcript_hash_base64();
        assert_eq!(
            auth,
            json!({"v":2,"type":"e2ee_auth","transcriptHashB64":hash,"deviceToken":"test-only","clientCapabilities":["caller.orca-cli.v1"]})
        );
        let ok = json!({"v":2,"type":"e2ee_authenticated","transcriptHashB64":hash});
        ws.send(Message::text(channel.seal_text(&ok.to_string())?))
            .await?;
        let cipher = ws.next().await.unwrap()?.into_text()?;
        let request: Value = serde_json::from_str(&channel.open_text(&cipher)?)?;
        assert_eq!(request["method"], "repo.list");
        assert_eq!(request["deviceToken"], "test-only");
        let response = json!({"id":request["id"],"ok":true,"result":{"repos":[]},"_meta":{"runtimeId":"test-host"}});
        for frame in [json!({"_keepalive":true}), response] {
            ws.send(Message::text(channel.seal_text(&frame.to_string())?))
                .await?;
        }
        Ok::<_, anyhow::Error>(())
    });
    let response = inspect(Offer::read(offer.as_bytes())?, Query::Repositories).await?;
    peer.await??;
    assert_eq!(response["result"], json!({"repos":[]}));
    Ok(())
}

#[test]
fn rejects_mobile_and_relay_offers_and_invalid_pinned_endpoints_before_dialing() {
    let base = json!({"v":2,"endpoint":"ws://127.0.0.1:1234","publicKeyB64":STANDARD.encode([7u8;32]),"deviceToken":"test"});
    for (field, value) in [
        ("scope", json!("mobile")),
        ("scope", Value::Null),
        ("relay", Value::Null),
        ("endpoint", json!("https://example.org")),
        ("relay", json!({})),
        ("publicKeyB64", json!("not a key")),
        ("endpoint", json!("ws://0.0.0.0")),
        ("endpoint", json!("https://user:pass@example.com")),
    ] {
        let mut wire = base.clone();
        wire[field] = value;
        assert!(Offer::read(link(&wire).as_bytes()).is_err());
    }
}

#[test]
fn mobile_relay_parser_rejects_duplicate_route_and_credential_fields() {
    let key = [1; 32];
    let wire = json!({
        "v":2, "scope":"mobile", "endpoint":"ws://localhost:4070",
        "publicKeyB64":STANDARD.encode(key), "deviceToken":"test-only",
        "relay": {
          "v":1, "directorUrl":"https://director.example", "cellUrl":"https://cell.example",
          "assignmentEpoch":1, "relayHostId":&orca_relay_client::hash(&key)[..16],
          "inviteToken":URL_SAFE_NO_PAD.encode([2;32]), "inviteExpiresAt":orca_relay_client::now()+60000, "e2eeFraming":2
        }
    }).to_string();
    let prepare = |wire: &str| orca_remote::MobileProfile::prepare(&URL_SAFE_NO_PAD.encode(wire));
    assert!(prepare(&wire).is_ok());
    for key in ["cellUrl", "inviteToken", "deviceToken"] {
        let field = format!("\"{key}\":");
        let duplicate = wire.replacen(&field, &format!("{field}\"ignored\",{field}"), 1);
        assert!(prepare(&duplicate).is_err(), "accepted duplicate {key}");
    }
}
