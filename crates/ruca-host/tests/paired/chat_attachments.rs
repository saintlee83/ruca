#[path = "chat_attachments/stream.rs"]
mod stream;
use super::{peer::Peer, *};
use base64::engine::general_purpose::STANDARD;
use ruca_remote::{terminal_follow::Route, upload::attach};
use ruca_sessions::{Store as Sessions, chat::Provider};
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
async fn chat_upload_is_bound_to_the_conversation_connection_and_committed_digest() -> Result<()> {
    let home = tempdir()?;
    let work = tempdir()?;
    let chats = Sessions::at(home.path())?.chats()?;
    let chat = chats.create(work.path(), Provider::Claude)?;
    let private = chats.create(work.path(), Provider::Claude)?;
    let link = home.path().join("server.link");
    let mobile = home.path().join("mobile.link");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.arg("--receive-chat-attachments").arg(chat.to_string());
    let _host = start_command(cmd, home.path(), "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let begin = "agentSessionAttachment.uploadStart";
    let append = "agentSessionAttachment.uploadAppend";
    let commit = "agentSessionAttachment.uploadCommit";
    let abort = "agentSessionAttachment.uploadAbort";
    let start = |id, n| json!({"sessionId":id,"name":"note.txt","byteLength":n});
    let mut a = Peer::open(&link).await?;
    let mut b = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert_eq!(
        phone.call(begin, start(chat, 1)).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        a.call(begin, start(private, 1)).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        a.call(
            begin,
            json!({"sessionId":chat,"name":"../secret","byteLength":1})
        )
        .await?["ok"],
        false
    );
    let id = a.call(begin, start(chat, 3)).await?["result"]["uploadId"].clone();
    assert!(id.is_string());
    let chunk = |position, bytes: &[u8]| json!({"uploadId":id,"offset":position,"contentBase64":STANDARD.encode(bytes)});
    let same = json!({"uploadId":id});
    assert_eq!(
        b.call(append, chunk(0, b"a")).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(b.call(abort, same.clone()).await?["ok"], false);
    for _ in 0..2 {
        assert_eq!(
            a.call(append, chunk(0, b"a")).await?["result"]["receivedBytes"],
            1
        );
    }
    assert_eq!(a.call(append, chunk(0, b"d")).await?["ok"], false);
    assert_eq!(a.call(commit, same.clone()).await?["ok"], false);
    assert_eq!(
        a.call(append, chunk(1, b"bc")).await?["result"]["receivedBytes"],
        3
    );
    assert_eq!(
        a.call(
            commit,
            json!({"uploadId":id,"expectedSha256":"0".repeat(64)})
        )
        .await?["ok"],
        false
    );
    assert_eq!(
        a.call(abort, same.clone()).await?["result"],
        json!({"aborted":true})
    );
    assert!(chats.attachments(chat)?.is_empty());
    let limit = 50 * 1024 * 1024;
    let at_limit = a.call(begin, start(chat, limit)).await?["result"]["uploadId"].clone();
    assert!(at_limit.is_string());
    a.call(abort, json!({"uploadId":at_limit})).await?;
    assert_eq!(a.call(begin, start(chat, limit + 1)).await?["ok"], false);
    let empty = a.call(begin, start(chat, 0)).await?["result"]["uploadId"].clone();
    assert_eq!(
        a.call(
            append,
            json!({"uploadId":empty,"offset":0,"contentBase64":""})
        )
        .await?["result"]["receivedBytes"],
        0
    );
    a.call(abort, json!({"uploadId":empty})).await?;
    let item = a.call(begin, start(chat, 5)).await?["result"]["uploadId"].clone();
    assert!(item.is_string());
    drop(a);
    let end = Instant::now() + Duration::from_secs(4);
    while !chats.attachments(chat)?.is_empty() {
        anyhow::ensure!(
            Instant::now() < end,
            "Disconnected incomplete attachment survived"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let boundary = ruca_transport::catalog::CHAT_UPLOAD_CHUNK;
    let data = vec![0xa5; boundary + 13];
    let path = work.path().join("선택.bin");
    fs::write(&path, &data)?;
    let digest = ring::digest::digest(&ring::digest::SHA256, &data);
    let hash: String = digest.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    let r = attach(
        Offer::read_file(&link)?,
        Route::Direct,
        chat,
        &path,
        Some(&hash),
    )
    .await?;
    let id = Uuid::parse_str(r["result"]["attachmentId"].as_str().unwrap())?;
    assert_eq!(
        r["result"]["path"],
        format!("ruca-attachment:/agent-session-attachments/{chat}/{id}/선택.bin")
    );
    assert_eq!(r["result"]["sha256"], hash);
    assert_eq!(
        chats.read_attachment(chat, id, boundary as u64, 13)?.1,
        data[boundary..]
    );
    assert!(chats.read_attachment(private, id, 0, 1).is_err());
    assert!(chats.history(chat, None, 20)?.is_empty());
    assert_eq!(chats.attachments(chat)?.len(), 1);
    let reference = r["result"]["path"].as_str().unwrap();
    let read = "agentSessionAttachment.readTextChunk";
    let preview = "agentSessionAttachment.read";
    let range = |path: &str, offset, length| json!({"path":path,"offset":offset,"length":length});
    assert_eq!(
        b.call(read, range(reference, 1, 2)).await?["error"]["code"],
        "permission_denied"
    );
    let reader = home.path().join("reader.link");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.arg("--share-chat-attachments").arg(chat.to_string());
    let _reader = start_command(cmd, home.path(), "127.0.0.1:0", &reader, None, &[])?;
    let mut client = Peer::open(&reader).await?;
    assert_eq!(
        client.call(begin, start(chat, 1)).await?["error"]["code"],
        "permission_denied"
    );
    let reply = client
        .call(read, range(reference, boundary as u64, 13))
        .await?;
    assert_eq!(
        reply["result"],
        json!({"snapshot":hash,"size":data.len(),"bytesRead":13,"eof":true,"contentBase64":STANDARD.encode(&data[boundary..])})
    );
    assert_eq!(
        client.call(read, range(reference, 0, 256 * 1024)).await?["result"]["bytesRead"],
        256 * 1024
    );
    let mut wrong = range(reference, 0, 100);
    wrong["expectedSnapshot"] = "0".repeat(64).into();
    assert_eq!(
        client.call(read, wrong).await?["error"]["code"],
        "attachment_changed"
    );
    for path in ["/etc/passwd", &format!("ruca-attachment:{private}/{id}")] {
        assert_eq!(
            client.call(read, range(path, 0, 10)).await?["error"]["code"],
            "permission_denied"
        );
    }
    assert_eq!(
        client.call(preview, json!({"path":reference})).await?["error"]["code"],
        "attachment_preview_unavailable"
    );
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNQcGj4DwADRAHgMqq/hAAAAABJRU5ErkJggg==";
    let bytes = STANDARD.decode(png)?;
    let file = chats.attachment_start(chat, "preview.png", bytes.len() as u64, None)?;
    chats.attachment_append(chat, file.id, 0, &bytes)?;
    chats.attachment_commit(chat, file.id)?;
    let p = format!(
        "ruca-attachment:/agent-session-attachments/{chat}/{}/preview.png",
        file.id
    );
    let r = client.call(preview, json!({"path":p})).await?;
    assert_eq!(
        r["result"],
        json!({"content":png,"isBinary":true,"isImage":true,"mimeType":"image/png"})
    );
    Ok(())
}
