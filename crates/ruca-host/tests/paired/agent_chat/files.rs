use super::*;

#[tokio::test]
async fn paired_file_copy_requires_both_grants_and_a_committed_upload() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let root = tmp.path().join("project");
    let bin = tmp.path().join("bin");
    fs::create_dir(&root)?;
    install_chat_worker(&bin)?;
    Store::new(profile.clone()).add_as(&root, ProjectKind::Folder)?;
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let shared = chats.create(&root, Provider::Claude)?;
    let controlled = chats.create(&root, Provider::Claude)?;
    let both = chats.create(&root, Provider::Claude)?;
    let runtime = profile.join("runtime");
    let mut command = control_chat_command(&bin, both)?;
    command
        .arg("--control-agent-chat")
        .arg(controlled.to_string())
        .arg("--share-agent-chat")
        .arg(shared.to_string())
        .arg("--receive-chat-attachments")
        .arg(shared.to_string())
        .arg("--receive-chat-attachments")
        .arg(both.to_string());
    let _host = start_command(command, &profile, "127.0.0.1:0", &runtime, None, &[])?;
    let mut peer = Peer::open(&runtime).await?;
    let upload = result(
        &mut peer,
        "agentSessionAttachment.uploadStart",
        json!({"sessionId":both,"name":"brief.txt","byteLength":3}),
    )
    .await?;
    let id: Uuid = serde_json::from_value(upload["uploadId"].clone())?;
    let call =
        |chat| json!({"sessionId":chat,"requestId":Uuid::new_v4(),"files":[id],"prompt":"read"});
    let enqueue = "ruca.agentSession.enqueue";
    assert_eq!(peer.call(enqueue, call(both)).await?["ok"], false);
    result(
        &mut peer,
        "agentSessionAttachment.uploadAppend",
        json!({"uploadId":id,"offset":0,"contentBase64":"YWJj"}),
    )
    .await?;
    result(
        &mut peer,
        "agentSessionAttachment.uploadCommit",
        json!({"uploadId":id}),
    )
    .await?;
    for chat in [shared, controlled] {
        assert_eq!(
            peer.call(enqueue, call(chat)).await?["error"]["code"],
            "permission_denied"
        );
        assert!(chats.queue_list(chat)?.is_empty());
    }
    let request = Uuid::new_v4();
    let command = RuntimeRequest::Chat(Box::new(Request {
        chat: both,
        command: Chat::Enqueue {
            request_id: request,
            prompt: "read".into(),
            images: vec![],
            files: vec![id],
        },
    }));
    let reply = inspect(Offer::read_file(&runtime)?, command).await?;
    assert!(reply["result"]["id"].is_string(), "{reply}");
    let mut retry = call(both);
    retry["requestId"] = json!(request);
    assert_eq!(result(&mut peer, enqueue, retry).await?, reply["result"]);
    let rows = chats.queue_list(both)?;
    assert_eq!(rows.len(), 1);
    let (body, files) = ruca_sessions::chat::files::split(&rows[0].prompt);
    assert_eq!(body, "read");
    assert_eq!(files[0].id, id);
    assert_eq!(fs::read(&files[0].path)?, b"abc");
    let listed = result(
        &mut peer,
        "ruca.agentSession.queue",
        json!({"sessionId":both}),
    )
    .await?;
    assert!(!listed.to_string().contains("chat-files"));
    assert_eq!(listed["queue"][0]["prompt"], "read");
    assert!(!root.join("count").exists());
    Ok(())
}
