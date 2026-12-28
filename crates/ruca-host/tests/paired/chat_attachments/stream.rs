use super::*;
use ruca_transport::catalog::{CHAT_STREAM_BYTES as FRAME, CHAT_STREAM_FRAMES, CHAT_UPLOAD_STREAM};
use std::path::PathBuf;

const BEGIN: &str = "agentSessionAttachment.uploadStart";
const STREAM: &str = "agentSessionAttachment.uploadStream";
const APPEND: &str = "agentSessionAttachment.uploadAppend";
const COMMIT: &str = "agentSessionAttachment.uploadCommit";
const ABORT: &str = "agentSessionAttachment.uploadAbort";

struct Fixture {
    _host: Host,
    chats: ruca_sessions::chat::Chats,
    selected: Uuid,
    other: Uuid,
    link: PathBuf,
    phone: PathBuf,
    temp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Result<Self> {
        let temp = tempdir()?;
        let home = temp.path().join("home");
        let work = temp.path().join("workspace");
        fs::create_dir(&work)?;
        Store::new(home.clone()).add_as(&work, ProjectKind::Folder)?;
        let chats = Sessions::at(&home)?.chats()?;
        let selected = chats.create(&work, Provider::Claude)?;
        let other = chats.create(&work, Provider::Claude)?;
        let link = home.join("runtime");
        let phone = home.join("mobile");
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        cmd.arg("--receive-chat-attachments")
            .arg(selected.to_string())
            .arg("--share-terminals")
            .arg(&work);
        let host = start_command(cmd, &home, "127.0.0.1:0", &link, Some(&phone), &[])?;
        Ok(Self {
            _host: host,
            temp,
            chats,
            selected,
            other,
            link,
            phone,
        })
    }
    async fn open(&self) -> Result<Peer> {
        Peer::open(&self.link).await
    }
    async fn stage(&self, peer: &mut Peer, size: usize) -> Result<Value> {
        let reply = peer
            .call(
                BEGIN,
                json!({"sessionId":self.selected,"name":"선택.bin","byteLength":size}),
            )
            .await?;
        let id = reply["result"]["uploadId"].clone();
        anyhow::ensure!(
            reply["ok"] == true && id.is_string(),
            "Stage failed: {reply}"
        );
        Ok(json!({"uploadId":id}))
    }
    async fn empty(&self) -> Result<()> {
        let until = Instant::now() + Duration::from_secs(60);
        while !self.chats.attachments(self.selected)?.is_empty() {
            anyhow::ensure!(Instant::now() < until, "Pending attachment survived");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok(())
    }
}

async fn event(peer: &mut Peer, request: &str, body: Value) -> Result<()> {
    let reply = peer.recv().await?;
    assert_eq!(reply["id"], request, "{reply}");
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(reply["streaming"], true);
    assert_eq!(reply["result"], body);
    Ok(())
}

async fn begin(peer: &mut Peer, request: &str, upload: &Value) -> Result<()> {
    peer.send(request, STREAM, upload.clone()).await?;
    event(peer, request, json!({"type":"start"})).await
}

#[tokio::test]
async fn only_the_owner_can_stream_exact_frames_and_end_precedes_a_separate_verified_commit()
-> Result<()> {
    let f = Fixture::new()?;
    let mut owner = f.open().await?;
    let mut foreign = f.open().await?;
    let mut mobile = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&f.phone)?, "mobile")?,
        false,
    )
    .await?;
    assert!(
        owner
            .call("status.get", json!({}))
            .await?
            .to_string()
            .contains(CHAT_UPLOAD_STREAM)
    );
    assert!(
        !mobile
            .call("status.get", json!({}))
            .await?
            .to_string()
            .contains(CHAT_UPLOAD_STREAM)
    );
    let unauthorized = json!({"sessionId":f.other,"name":"no","byteLength":3});
    assert_eq!(
        owner.call(BEGIN, unauthorized).await?["error"]["code"],
        "permission_denied"
    );
    let upload = f.stage(&mut owner, FRAME + 3).await?;
    for other in [&mut mobile, &mut foreign] {
        assert_eq!(
            other.call(STREAM, upload.clone()).await?["error"]["code"],
            "permission_denied"
        );
    }
    let mut override_chat = upload.clone();
    override_chat["sessionId"] = json!(f.other);
    assert_eq!(
        owner.call(STREAM, override_chat).await?["error"]["code"],
        "invalid_params"
    );
    begin(&mut owner, "body", &upload).await?;
    assert_eq!(
        owner.call(STREAM, upload.clone()).await?["error"]["code"],
        "attachment_stream_started"
    );
    assert_eq!(
        owner.call(COMMIT, upload.clone()).await?["error"]["code"],
        "attachment_stream_incomplete"
    );
    assert_eq!(
        owner.call("terminal.multiplex", json!({})).await?["error"]["code"],
        "permission_denied"
    );
    let append = json!({"uploadId":upload["uploadId"],"offset":0,"contentBase64":"YQ=="});
    assert_eq!(
        owner.call(APPEND, append.clone()).await?["error"]["code"],
        "attachment_stream_started"
    );
    let mut bytes = vec![0xff; FRAME];
    owner.raw_binary(&bytes).await?;
    event(
        &mut owner,
        "body",
        json!({"type":"progress","written":FRAME}),
    )
    .await?;
    assert_eq!(
        owner.call(COMMIT, upload.clone()).await?["error"]["code"],
        "attachment_stream_incomplete"
    );
    owner.raw_binary(&[0, 22, 231]).await?;
    bytes.extend_from_slice(&[0, 22, 231]);
    event(
        &mut owner,
        "body",
        json!({"type":"progress","written":bytes.len()}),
    )
    .await?;
    event(&mut owner, "body", json!({"type":"end"})).await?;
    let original = f.chats.attachments(f.selected)?.pop().unwrap();
    assert_eq!(original.received, bytes.len() as u64);
    assert!(!original.ready);
    assert!(
        f.chats
            .read_attachment(f.selected, original.id, 0, 12)
            .is_err()
    );
    assert_eq!(
        owner.call(STREAM, upload.clone()).await?["error"]["code"],
        "attachment_stream_started"
    );
    assert_eq!(
        owner.call(APPEND, append).await?["error"]["code"],
        "attachment_stream_started"
    );
    let mut wrong = upload.clone();
    wrong["expectedSha256"] = json!("0".repeat(64));
    assert_eq!(
        owner.call(COMMIT, wrong).await?["error"]["code"],
        "invalid_params"
    );
    assert!(!f.chats.attachments(f.selected)?[0].ready);
    let receipt = owner.call(COMMIT, upload.clone()).await?;
    let hash: String = ring::digest::digest(&ring::digest::SHA256, &bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(receipt["result"]["sha256"], hash);
    assert_eq!(receipt["result"]["attachmentId"], original.id.to_string());
    assert_eq!(
        f.chats
            .read_attachment(f.selected, original.id, FRAME as u64 - 1, 4)?
            .1,
        bytes[FRAME - 1..]
    );
    assert!(f.chats.attachments(f.other)?.is_empty());
    assert!(f.chats.history(f.selected, None, 1)?.is_empty());
    assert_eq!(
        owner.call(COMMIT, upload.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        owner.call(STREAM, upload).await?["error"]["code"],
        "permission_denied"
    );
    let empty = f.stage(&mut owner, 0).await?;
    begin(&mut owner, "empty", &empty).await?;
    event(&mut owner, "empty", json!({"type":"end"})).await?;
    assert_eq!(owner.call(COMMIT, empty).await?["result"]["byteLength"], 0);
    Ok(())
}

#[tokio::test]
async fn malformed_frames_cancel_the_body_without_poisoning_the_next_stage() -> Result<()> {
    let f = Fixture::new()?;
    let mut peer = f.open().await?;
    for bad in [vec![], vec![1; 32], vec![4; FRAME + 1]] {
        let pending = f.stage(&mut peer, FRAME + 5).await?;
        begin(&mut peer, "invalid", &pending).await?;
        peer.raw_binary(&bad).await?;
        let failure = peer.recv().await?;
        assert_eq!(failure["id"], "invalid");
        assert_eq!(failure["error"]["code"], "attachment_stream_frame");
        assert_eq!(
            peer.call(COMMIT, pending).await?["error"]["code"],
            "permission_denied"
        );
        f.empty().await?;
    }
    let pending = f.stage(&mut peer, FRAME + 2).await?;
    begin(&mut peer, "tail", &pending).await?;
    peer.raw_binary(&vec![7; FRAME]).await?;
    event(
        &mut peer,
        "tail",
        json!({"type":"progress","written":FRAME}),
    )
    .await?;
    peer.raw_binary(&[2]).await?;
    assert_eq!(
        peer.recv().await?["error"]["code"],
        "attachment_stream_frame"
    );
    f.empty().await?;
    let pending = f.stage(&mut peer, 12).await?;
    begin(&mut peer, "canceled", &pending).await?;
    assert_eq!(
        peer.call(ABORT, pending.clone()).await?["result"]["aborted"],
        true
    );
    let stopped = peer.recv().await?;
    assert_eq!(stopped["id"], "canceled");
    assert_eq!(stopped["error"]["code"], "attachment_stream_aborted");
    assert_eq!(
        peer.call(STREAM, pending).await?["error"]["code"],
        "permission_denied"
    );
    f.empty().await?;
    Ok(())
}

#[tokio::test]
async fn legacy_chunking_terminal_mux_and_idle_sockets_cannot_switch_to_a_body() -> Result<()> {
    let f = Fixture::new()?;
    let mut peer = f.open().await?;
    let upload = f.stage(&mut peer, 3).await?;
    let legacy = json!({"uploadId":upload["uploadId"],"offset":0,"contentBase64":"YQ=="});
    assert_eq!(
        peer.call(APPEND, legacy).await?["result"]["receivedBytes"],
        1
    );
    assert_eq!(
        peer.call(STREAM, upload.clone()).await?["error"]["code"],
        "attachment_stream_started"
    );
    assert_eq!(peer.call(ABORT, upload).await?["ok"], true);
    assert_eq!(
        peer.call("terminal.multiplex", json!({})).await?["result"]["type"],
        "ready"
    );
    let pending = f.stage(&mut peer, 4).await?;
    assert_eq!(
        peer.call(STREAM, pending.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(peer.call(ABORT, pending).await?["ok"], true);
    drop(peer);
    let mut idle = f.open().await?;
    let _fresh = f.stage(&mut idle, FRAME).await?;
    idle.raw_binary(&vec![1; FRAME]).await?;
    assert!(idle.recv().await.is_err());
    drop(idle);
    f.empty().await?;
    let mut interrupted = f.open().await?;
    let pending = f.stage(&mut interrupted, FRAME + 9).await?;
    begin(&mut interrupted, "gone", &pending).await?;
    interrupted.raw_binary(&vec![1; FRAME]).await?;
    event(
        &mut interrupted,
        "gone",
        json!({"type":"progress","written":FRAME}),
    )
    .await?;
    drop(interrupted);
    f.empty().await?;
    assert_eq!(
        f.open().await?.call(STREAM, pending).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[tokio::test]
async fn cli_sends_more_than_one_window_and_aborts_a_failed_digest() -> Result<()> {
    let f = Fixture::new()?;
    let payload: Vec<u8> = (0..(CHAT_STREAM_FRAMES + 1) * FRAME + 17)
        .map(|n| n as u8)
        .collect();
    let path = f.temp.path().join("binary.bin");
    fs::write(&path, &payload)?;
    let wrong = "0".repeat(64);
    assert!(
        attach(
            Offer::read_file(&f.link)?,
            Route::Direct,
            f.selected,
            &path,
            Some(&wrong)
        )
        .await
        .is_err()
    );
    f.empty().await?;
    let result = attach(
        Offer::read_file(&f.link)?,
        Route::Direct,
        f.selected,
        &path,
        None,
    )
    .await?;
    let receipt = &result["result"];
    let item: Uuid = serde_json::from_value(receipt["attachmentId"].clone())?;
    assert_eq!(receipt["byteLength"], payload.len());
    assert_eq!(f.chats.attachments(f.selected)?.len(), 1);
    let mut offset = 0;
    for bytes in payload.chunks(FRAME) {
        let (_, stored) = f
            .chats
            .read_attachment(f.selected, item, offset, bytes.len())?;
        assert_eq!(stored, bytes);
        offset += bytes.len() as u64;
    }
    Ok(())
}
