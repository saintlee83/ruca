use super::{peer::Peer, *};
use ruca_remote::RuntimeRequest;
use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use uuid::Uuid;

async fn incoming(listener: &TcpListener) -> Result<(TcpStream, Value)> {
    let (mut sock, _) = tokio::time::timeout(Duration::from_secs(60), listener.accept()).await??;
    let mut header = Vec::new();
    while !header.ends_with(b"\r\n\r\n") {
        header.push(sock.read_u8().await?);
        anyhow::ensure!(header.len() < 8192);
    }
    let header = String::from_utf8(header)?.to_ascii_lowercase();
    if header.starts_with("get /api/tags ") {
        return Ok((sock, Value::Null));
    }
    anyhow::ensure!(header.starts_with("post /api/generate "));
    let n = header
        .lines()
        .find_map(|line| line.strip_prefix("content-length: "))
        .unwrap()
        .parse::<usize>()?;
    let mut data = vec![0; n];
    sock.read_exact(&mut data).await?;
    Ok((sock, serde_json::from_slice(&data)?))
}
async fn respond(mut sock: TcpStream, body: &str) -> Result<()> {
    let reply = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    sock.write_all(reply.as_bytes()).await?;
    Ok(())
}

#[tokio::test]
async fn paired_drafts_stream_only_the_selected_patch_and_cancel_exact_generation() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let root = tmp.path().join("project");
    fs::create_dir(&root)?;
    let git = |args: &[&str]| -> Result<()> {
        let out = Command::new("git")
            .current_dir(&root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", tmp.path().join("empty"))
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(args)
            .output()?;
        anyhow::ensure!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(())
    };
    git(&["init", "-q", "-b", "main"])?;
    git(&["commit", "-qm", "root", "--allow-empty"])?;
    git(&["checkout", "-qb", "change"])?;
    fs::write(root.join("merged"), "review context\n")?;
    git(&["add", "merged"])?;
    git(&["commit", "-qm", "review"])?;
    fs::write(root.join("file"), "staged only\n")?;
    git(&["add", "file"])?;
    fs::write(root.join("file"), "private working edit\n")?;
    fs::write(root.join("untracked"), "private untracked\n")?;
    Store::new(profile.clone()).add_as(&root, ProjectKind::Git)?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command
        .arg("--allow-git-draft")
        .arg(&root)
        .arg(listener.local_addr()?.port().to_string())
        .arg("local:test");
    let runtime = profile.join("runtime");
    let mobile = profile.join("mobile");
    let _host = start_command(
        command,
        &profile,
        "127.0.0.1:0",
        &runtime,
        Some(&mobile),
        &[],
    )?;
    let mut peer = Peer::open(&runtime).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let worktree = root.to_str().unwrap().to_string();
    let (reply, server) = tokio::join!(
        inspect(
            Offer::read_file(&runtime)?,
            RuntimeRequest::GitDraftModels {
                worktree: worktree.clone()
            }
        ),
        async {
            let (socket, p) = incoming(&listener).await?;
            assert!(p.is_null());
            respond(
                socket,
                &json!({"models":[{"name":"private"},{"name":"local:test"}]}).to_string(),
            )
            .await
        }
    );
    server?;
    assert_eq!(reply?["result"]["models"], json!(["local:test"]));
    let request = |id| json!({"worktree":worktree,"generationId":id,"stream":true});
    let commit = "git.generateCommitMessage";
    let pr = "git.generatePullRequestFields";
    let id = Uuid::new_v4();
    assert_eq!(
        phone.call(commit, request(id)).await?["error"]["code"],
        "permission_denied"
    );
    let mut invalid = request(id);
    invalid["port"] = json!(4567);
    assert_eq!(
        peer.call(commit, invalid).await?["error"]["code"],
        "invalid_params"
    );
    peer.send("draft", commit, request(id)).await?;
    let (mut socket, prompt) = incoming(&listener).await?;
    assert_eq!(prompt["model"], "local:test");
    assert_eq!(prompt["stream"], true);
    let diff = prompt["prompt"].as_str().unwrap();
    assert!(diff.contains("+staged only"), "{diff}");
    assert!(!diff.contains("review context") && !diff.contains("private"));
    let first = format!(
        "{}\n",
        json!({"done":false,"response":"{\"title\":\"변경","thinking":"PRIVATE"})
    );
    let last = format!(
        "{}\n",
        json!({"done":true,"response":" 사항\",\"body\":\"Notes\"}"})
    );
    socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{first}",first.len()+last.len()).as_bytes()).await?;
    let event = peer.recv().await?;
    assert_eq!(event["streaming"], true);
    assert!(!event.to_string().contains("PRIVATE"));
    assert_eq!(event["result"]["generationId"], id.to_string());
    socket.write_all(last.as_bytes()).await?;
    assert_eq!(peer.recv().await?["streaming"], true);
    let done = peer.recv().await?;
    assert_eq!(done["result"]["message"], "변경 사항\n\nNotes", "{done}");
    let mut review = request(Uuid::new_v4());
    review["base"] = json!("main");
    peer.send("pr", pr, review).await?;
    let (socket, prompt) = incoming(&listener).await?;
    assert!(
        prompt["prompt"]
            .as_str()
            .unwrap()
            .contains("review context")
    );
    assert!(!prompt["prompt"].as_str().unwrap().contains("staged only"));
    let body = json!({"done":true,"response":"{\"title\":\"Summary\"}"}).to_string();
    respond(socket, &body).await?;
    assert_eq!(peer.recv().await?["streaming"], true);
    assert_eq!(peer.recv().await?["result"]["title"], "Summary");
    let id = Uuid::new_v4();
    peer.send("cancel-me", commit, request(id)).await?;
    let (mut socket, _) = incoming(&listener).await?;
    let cancel = |generation_id| {
        inspect(
            Offer::read_file(&runtime).unwrap(),
            RuntimeRequest::GitCancelDraft {
                worktree: worktree.clone(),
                generation_id,
                review: false,
            },
        )
    };
    assert_eq!(cancel(Uuid::new_v4()).await?["result"]["canceled"], false);
    assert_eq!(cancel(id).await?["result"]["canceled"], true);
    assert_eq!(peer.recv().await?["error"]["code"], "draft_canceled");
    let mut buf = [0u8; 1];
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(4), socket.read(&mut buf)).await??,
        0
    );
    let mut changed = request(Uuid::new_v4());
    changed["stream"] = json!(false);
    peer.send("stale", commit, changed).await?;
    let (socket, _) = incoming(&listener).await?;
    fs::write(root.join("file"), "now changed")?;
    git(&["add", "file"])?;
    respond(socket, &body).await?;
    assert_eq!(peer.recv().await?["error"]["code"], "draft_changed");
    Ok(())
}

#[tokio::test]
async fn jira_title_drafts_are_cancelable_without_issue_permissions_or_token_forwarding()
-> Result<()> {
    use ruca_remote::jira_tasks::{Command as Task, Request};
    let tmp = tempdir()?;
    let root = tmp.path();
    let runtime = root.join("runtime");
    let mobile = root.join("mobile");
    let local = TcpListener::bind("127.0.0.1:0").await?;
    let site = "https://sample.invalid/jira";
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.arg("--allow-jira-summary")
        .arg(site)
        .arg(local.local_addr()?.port().to_string())
        .arg("local:test");
    let _host = start_command(cmd, root, "127.0.0.1:0", &runtime, Some(&mobile), &[])?;
    let mut peer = Peer::open(&runtime).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let draft = Uuid::new_v4();
    let request = Uuid::new_v4();
    let generate = "jira.generateIssueSummary";
    let input = json!({"siteId":site,"requestId":request,"draftId":draft,"description":"일".repeat(32000),"projectName":"Demo"});
    // Mobile always keeps the small frame limit, independently of the
    // explicitly approved runtime's text-generation limit.
    let mut small = input.clone();
    small["description"] = json!("fixture");
    assert_eq!(
        phone.call(generate, small).await?["error"]["code"],
        "permission_denied"
    );
    assert!(phone.call(generate, input.clone()).await.is_err());
    assert_eq!(
        peer.call("jira.listIssues", json!({"siteId":site})).await?["error"]["code"],
        "permission_denied"
    );
    let mut bad = input.clone();
    bad["model"] = "different".into();
    assert_eq!(
        peer.call(generate, bad).await?["error"]["code"],
        "invalid_params"
    );
    bad = input.clone();
    bad["siteId"] = "https://another.invalid".into();
    assert_eq!(
        peer.call(generate, bad).await?["error"]["code"],
        "permission_denied"
    );
    peer.send("title", generate, input.clone()).await?;
    let (socket, body) = incoming(&local).await?;
    assert_eq!(body["model"], "local:test");
    assert!(!body.to_string().contains("sample.invalid"));
    assert!(!body.to_string().contains(&request.to_string()));
    let shown: Value = serde_json::from_str(body["prompt"].as_str().unwrap())?;
    assert_eq!(shown["description"], input["description"]);
    let response = json!({"done":true,"thinking":"not forwarded","response":json!({"summary":"확인할 작업"}).to_string()});
    respond(socket, &response.to_string()).await?;
    let receipt = peer.recv().await?;
    assert_eq!(receipt["result"]["summary"], "확인할 작업", "{receipt}");
    assert!(!receipt.to_string().contains("not forwarded"));
    peer.send("pending", generate, input.clone()).await?;
    let (mut socket, _) = incoming(&local).await?;
    let cancel = |draft_id, request_id| {
        inspect(
            Offer::read_file(&runtime).unwrap(),
            RuntimeRequest::JiraTasks(Box::new(Request {
                site: site.into(),
                command: Task::Cancel {
                    draft_id,
                    request_id,
                },
            })),
        )
    };
    assert_eq!(
        cancel(Uuid::new_v4(), request).await?["result"]["canceled"],
        false
    );
    assert_eq!(
        cancel(draft, Uuid::new_v4()).await?["result"]["canceled"],
        false
    );
    assert_eq!(cancel(draft, request).await?["result"]["canceled"], true);
    assert_eq!(peer.recv().await?["error"]["code"], "draft_canceled");
    let mut buf = [0u8; 1];
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(4), socket.read(&mut buf)).await??,
        0
    );
    peer.send("dropped", generate, input).await?;
    let (mut socket, _) = incoming(&local).await?;
    drop(peer);
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(4), socket.read(&mut buf)).await??,
        0
    );
    Ok(())
}
