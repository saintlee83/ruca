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

async fn accept_request(
    listener: &TcpListener,
    host: &KeyPair,
) -> Result<(
    tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    orca_transport::paired::Session,
    Value,
)> {
    let mut ws = accept_async(listener.accept().await?.0).await?;
    let hello = ws.next().await.unwrap()?.into_text()?;
    let (ready, mut channel) =
        accept_hello(&serde_json::from_str(&hello)?, host, Transport::Direct)?;
    ws.send(Message::text(ready.to_string())).await?;
    let cipher = ws.next().await.unwrap()?.into_text()?;
    let auth: Value = serde_json::from_str(&channel.open_text(&cipher)?)?;
    let hash = channel.transcript_hash_base64();
    assert_eq!(
        auth,
        json!({"v":2,"type":"e2ee_auth","transcriptHashB64":hash,"deviceToken":"test-only","clientCapabilities":["caller.orca-cli.v1","repo.search-qualified-refs.v1","repo.search-canonical-refs.v1","git.conflict-operation.revert.v1"]})
    );
    let ok = json!({"v":2,"type":"e2ee_authenticated","transcriptHashB64":hash});
    ws.send(Message::text(channel.seal_text(&ok.to_string())?))
        .await?;
    let cipher = ws.next().await.unwrap()?.into_text()?;
    let request: Value = serde_json::from_str(&channel.open_text(&cipher)?)?;
    Ok((ws, channel, request))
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
        let (mut ws, mut channel, request) = accept_request(&listener, &host).await?;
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

#[cfg(not(any(target_os = "ios", target_os = "android")))]
#[tokio::test]
async fn jira_cli_outputs_only_correlated_events_and_fails_on_incomplete_transfers() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let host = KeyPair::generate();
    let wire = json!({"v":2,"scope":"runtime","endpoint":format!("ws://{}",listener.local_addr()?),"publicKeyB64":STANDARD.encode(host.public_key.as_bytes()),"deviceToken":"test-only"});
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("runtime.link");
    std::fs::write(&file, link(&wire))?;
    for mode in [
        "complete",
        "truncated",
        "uncorrelated",
        "end-first",
        "oversize",
    ] {
        let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_ruca-remote"));
        let cli = cmd
            .arg("--pairing-file")
            .arg(&file)
            .args([
                "jira-stream",
                "comments",
                "--site",
                "https://fixture.atlassian.net",
                "--key",
                "ENG-7",
                "--start",
                "5",
                "--limit",
                "9",
            ])
            .output();
        let peer = async {
            let (mut ws, mut channel, p) = accept_request(&listener, &host).await?;
            assert_eq!(p["method"], "jira.issueCommentsStream");
            assert_eq!(
                p["params"],
                json!({"key":"ENG-7","siteId":"https://fixture.atlassian.net","strict":true,"startAt":5,"maxResults":9})
            );
            let chunk = json!({"type":"chunk","content":"{\"comment\":\"🌱\"}"});
            let end = json!({"type":"end"});
            let events = match mode {
                "complete" => vec![chunk, end],
                "truncated" | "uncorrelated" => vec![chunk],
                "oversize" => vec![json!({"type":"chunk","content":"🌱".repeat(131073)})],
                _ => vec![end],
            };
            for event in events {
                let id = if mode == "uncorrelated" {
                    json!("other-id")
                } else {
                    p["id"].clone()
                };
                let reply = json!({"id":id,"ok":true,"_meta":{"runtimeId":"test-host"},"streaming":true,"result":event});
                ws.send(Message::text(channel.seal_text(&reply.to_string())?))
                    .await?;
            }
            Ok::<_, anyhow::Error>(())
        };
        let (output, done) = tokio::join!(cli, peer);
        done?;
        let output = output?;
        assert_eq!(
            output.status.success(),
            mode == "complete",
            "{mode}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let events = std::str::from_utf8(&output.stdout)?
            .lines()
            .map(serde_json::from_str::<Value>)
            .collect::<Result<Vec<_>, _>>()?;
        let kinds: Vec<_> = events.iter().map(|v| v["type"].as_str().unwrap()).collect();
        let expected = match mode {
            "complete" => vec!["chunk", "end"],
            "truncated" => vec!["chunk"],
            _ => vec![],
        };
        assert_eq!(kinds, expected, "{mode}");
    }
    Ok(())
}

#[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
#[tokio::test]
async fn ssh_terminal_create_checks_destination_approval_before_sending_the_mutation() -> Result<()>
{
    use std::os::unix::fs::PermissionsExt;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let host = KeyPair::generate();
    let dir = tempfile::tempdir()?;
    let pairing = dir.path().join("runtime.link");
    let wire = json!({"v":2,"scope":"runtime","endpoint":format!("ws://{}",listener.local_addr()?),
        "publicKeyB64":STANDARD.encode(host.public_key.as_bytes()),"deviceToken":"test-only"});
    std::fs::write(&pairing, link(&wire))?;
    // Isolate the CLI transport using its loopback-only stdio bridge in place of OpenSSH.
    let ssh = dir.path().join("ssh");
    std::fs::write(
        &ssh,
        r#"#!/bin/sh
while [ "$#" -gt 1 ]; do
    if [ "$1" = "-W" ]; then exec "$RUCA_TEST_REMOTE" wsl-stdio "$2"; fi
    shift
done
exit 1
"#,
    )?;
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o700))?;
    let binary = env!("CARGO_BIN_EXE_ruca-remote");
    let id = uuid::Uuid::new_v4().to_string();
    for approved in [false, true] {
        let mut cmd = tokio::process::Command::new(binary);
        cmd.env("PATH", dir.path())
            .env("RUCA_TEST_REMOTE", binary)
            .kill_on_drop(true)
            .arg("--pairing-file")
            .arg(&pairing)
            .args([
                "--ssh",
                "test-target",
                "terminal-create",
                "/example",
                "--request-id",
                &id,
            ]);
        let peer = async {
            let (mut ws, mut session, request) = accept_request(&listener, &host).await?;
            assert_eq!(request["method"], "status.get");
            let caps = if approved {
                vec![orca_transport::catalog::APPROVED_TERMINAL_CREATE]
            } else {
                Vec::new()
            };
            let response = |req: &Value, result: Value| json!({"id":req["id"],"ok":true,"_meta":{"runtimeId":"test-host"},"result":result});
            ws.send(Message::text(session.seal_text(
                &response(&request, json!({"capabilities":caps})).to_string(),
            )?))
            .await?;
            if approved {
                let cipher = ws.next().await.unwrap()?.into_text()?;
                let request: Value = serde_json::from_str(&session.open_text(&cipher)?)?;
                assert_eq!(request["method"], "terminal.create");
                assert_eq!(
                    request["params"],
                    json!({"worktree":"/example","clientMutationId":id})
                );
                ws.send(Message::text(session.seal_text(
                    &response(&request, json!({"ptyId":id})).to_string(),
                )?))
                .await?;
            } else {
                assert!(!matches!(ws.next().await, Some(Ok(Message::Text(_)))));
            }
            anyhow::Ok(())
        };
        let (output, result) = tokio::time::timeout(std::time::Duration::from_secs(15), async {
            tokio::join!(cmd.output(), peer)
        })
        .await?;
        result?;
        let output = output?;
        assert_eq!(
            output.status.success(),
            approved,
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        if approved {
            assert_eq!(
                serde_json::from_slice::<Value>(&output.stdout)?["result"]["ptyId"],
                id
            );
        } else {
            assert!(
                String::from_utf8_lossy(&output.stderr).contains("operator-approved PTY launch")
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn scoped_stage_demands_the_exact_receipt_from_older_paired_hosts() -> Result<()> {
    use orca_remote::{GitOperation, RuntimeRequest};
    for (result, accepted) in [
        (json!({"ok":true}), false),
        (json!({"ok":true,"stagedScope":"tracked"}), false),
        (json!({"ok":true,"stagedScope":"all"}), true),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let keys = KeyPair::generate();
        let offer = link(
            &json!({"v":2,"scope":"runtime","endpoint":format!("ws://{}",listener.local_addr()?),"publicKeyB64":STANDARD.encode(keys.public_key.as_bytes()),"deviceToken":"test-only"}),
        );
        let peer = tokio::spawn(async move {
            let (mut socket, mut channel, request) = accept_request(&listener, &keys).await?;
            assert_eq!(request["method"], "git.bulkStage");
            assert_eq!(
                request["params"],
                json!({"worktree":"id:tree","filePaths":[],"scope":"all"})
            );
            let response = json!({"id":request["id"],"ok":true,"result":result,"_meta":{"runtimeId":"legacy-host"}});
            socket
                .send(Message::text(channel.seal_text(&response.to_string())?))
                .await?;
            Ok::<_, anyhow::Error>(())
        });
        let answer = inspect(
            Offer::read(offer.as_bytes())?,
            RuntimeRequest::Git {
                worktree: "id:tree".into(),
                operation: GitOperation::StageScope {
                    scope: "all".into(),
                },
            },
        )
        .await;
        peer.await??;
        assert_eq!(answer.is_ok(), accepted);
    }
    Ok(())
}
