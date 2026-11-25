use super::*;
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use futures_util::{SinkExt, StreamExt};
use orca_transport::paired::{KeyPair, Transport, accept_hello};
use serde_json::json;
use std::{fs, net::SocketAddr, os::unix::fs::PermissionsExt};
use tokio::net::TcpListener;
use tokio_tungstenite::{accept_async, tungstenite::Message};

fn offer(addr: SocketAddr, key: &KeyPair) -> Offer {
    Offer::read(URL_SAFE_NO_PAD.encode(json!({"v":2,"scope":"runtime","endpoint":format!("ws://{addr}"),
        "publicKeyB64":STANDARD.encode(key.public_key.as_bytes()),"deviceToken":"fixture-owner-secret"}).to_string()).as_bytes()).unwrap()
}
fn registration() -> Distribution {
    Distribution {
        id: uuid::Uuid::new_v4(),
        name: "Ubuntu & Dev".into(),
        version: Some(2),
    }
}

#[tokio::test]
async fn fixed_guest_command_carries_paired_literal_arguments_and_host_denials() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let wsl = temp.path().join("wsl.exe");
    // Stand in for wsl.exe and its guest socket bridge. Exercise real child stdin/stdout,
    // the full WebSocket handshake, and the original authenticated runtime request.
    fs::write(
        &wsl,
        r#"#!/usr/bin/env python3
import json, os, pathlib, selectors, socket, sys
argv = sys.argv[1:]
pathlib.Path(__file__).with_name('guest-argv.json').write_text(json.dumps(argv))
assert argv[:5] == ['--distribution', 'Ubuntu & Dev', '--exec', '/usr/local/bin/ruca-remote', 'wsl-stdio'] and len(argv) == 6
host, port = argv[5].split(':')
s = socket.create_connection((host, int(port)))
selector = selectors.DefaultSelector()
selector.register(0, selectors.EVENT_READ); selector.register(s, selectors.EVENT_READ)
while True:
    for key, _ in selector.select():
        if key.fd == 0:
            data = os.read(0, 8192)
            if not data: sys.exit()
            s.sendall(data)
        else:
            data = s.recv(8192)
            if not data: sys.exit()
            sys.stdout.buffer.write(data); sys.stdout.buffer.flush()
"#,
    )?;
    fs::set_permissions(&wsl, fs::Permissions::from_mode(0o700))?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let host = KeyPair::generate();
    let addr = listener.local_addr()?;
    let link = offer(addr, &host);
    let repository = "/home/dev/project with spaces;$(whoami) & 'quoted'";
    let peer = tokio::spawn(async move {
        let mut ws = accept_async(listener.accept().await?.0).await?;
        let hello = ws.next().await.unwrap()?.into_text()?;
        let (ready, mut channel) =
            accept_hello(&serde_json::from_str(&hello)?, &host, Transport::Direct)?;
        ws.send(Message::text(ready.to_string())).await?;
        let text = ws.next().await.unwrap()?.into_text()?;
        let auth: Value = serde_json::from_str(&channel.open_text(&text)?)?;
        assert_eq!(auth["deviceToken"], "fixture-owner-secret");
        assert!(
            auth["clientCapabilities"]
                .as_array()
                .unwrap()
                .contains(&json!(orca_transport::catalog::SEARCH_CANONICAL_REFS))
        );
        let reply = json!({"v":2,"type":"e2ee_authenticated","transcriptHashB64":channel.transcript_hash_base64()});
        ws.send(Message::text(channel.seal_text(&reply.to_string())?))
            .await?;
        let text = ws.next().await.unwrap()?.into_text()?;
        let rpc: Value = serde_json::from_str(&channel.open_text(&text)?)?;
        assert_eq!(rpc["method"], "files.read");
        assert_eq!(rpc["params"]["worktree"], repository);
        let denied = json!({"id":rpc["id"],"ok":false,"error":{"code":"permission_denied","message":"not shared"},"_meta":{"runtimeId":"guest"}});
        ws.send(Message::text(channel.seal_text(&denied.to_string())?))
            .await?;
        let frame = ws.next().await.unwrap()?.into_text()?;
        let search: Value = serde_json::from_str(&channel.open_text(&frame)?)?;
        assert_eq!(search["method"], "repo.searchRefs");
        assert_eq!(
            search["params"],
            json!({"repo":repository,"query":"topic/Here","limit":2,"namespace":"remote"})
        );
        let row = json!({"refs":["refs/remotes/team/topic/Here"],"refDetails":[{"refName":"refs/remotes/team/topic/Here","localBranchName":"topic/Here"}],"namespace":"remote","truncated":false});
        let reply = json!({"id":search["id"],"ok":true,"result":row,"_meta":{"runtimeId":"guest"}});
        ws.send(Message::text(channel.seal_text(&reply.to_string())?))
            .await?;
        Ok::<_, anyhow::Error>(())
    });
    let mut connection =
        connect_registered(&wsl, &[registration()], "ubuntu & dev", link, temp.path()).await?;
    let reply = connection
        .request(RuntimeRequest::File {
            worktree: repository.into(),
            relative_path: "a b".into(),
            operation: crate::FileOperation::Read,
        })
        .await?;
    assert_eq!(reply["error"]["code"], "permission_denied");
    let search = connection
        .request(RuntimeRequest::RepoSearchRefs {
            selector: repository.into(),
            query: "topic/Here".into(),
            limit: Some(2),
            remote: true,
        })
        .await?;
    assert_eq!(
        search["result"]["refs"],
        json!(["refs/remotes/team/topic/Here"])
    );
    peer.await??;
    let args: Vec<String> =
        serde_json::from_slice(&fs::read(temp.path().join("guest-argv.json"))?)?;
    assert_eq!(
        args,
        [
            "--distribution",
            "Ubuntu & Dev",
            "--exec",
            "/usr/local/bin/ruca-remote",
            "wsl-stdio",
            &addr.to_string()
        ]
    );
    Ok(())
}

#[tokio::test]
async fn unregistered_ambiguous_internal_and_non_loopback_hosts_are_refused_before_launch() {
    let never = Path::new("/missing/wsl.exe");
    let key = KeyPair::generate();
    let local = "127.0.0.1:47329".parse().unwrap();
    for distro in ["-d", "docker-desktop-data", "ubuntu", "../../Ubuntu"] {
        assert!(
            connect_registered(never, &[registration()], distro, offer(local, &key), never)
                .await
                .is_err()
        );
    }
    let duplicate = connect_registered(
        never,
        &[registration(), registration()],
        "Ubuntu & Dev",
        offer(local, &key),
        never,
    )
    .await;
    assert!(duplicate.err().unwrap().to_string().contains("Ambiguous"));
    let external = "192.0.2.1:47329".parse().unwrap();
    let invalid = connect_registered(
        never,
        &[registration()],
        "Ubuntu & Dev",
        offer(external, &key),
        never,
    )
    .await;
    assert!(invalid.err().unwrap().to_string().contains("loopback link"));
}
