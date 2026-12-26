use super::*;
use anyhow::Context;
use base64::engine::general_purpose::STANDARD;
use futures_util::{SinkExt, StreamExt};
use ruca_transport::{
    catalog::{SEARCH_CANONICAL_REFS, SEARCH_QUALIFIED_REFS},
    paired::{ClientHandshake, Transport},
};
use tokio_tungstenite::{connect_async, tungstenite::Message};

async fn wire(link: &Path, capabilities: Value, params: Value) -> Result<Value> {
    wire_method(link, capabilities, "repo.searchRefs", params).await
}
pub(super) async fn wire_method(
    link: &Path,
    capabilities: Value,
    method: &str,
    params: Value,
) -> Result<Value> {
    let uri = fs::read_to_string(link)?;
    let code = uri
        .trim()
        .strip_prefix("ruca://pair?code=")
        .context("pair URI")?;
    let offer: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(code)?)?;
    let key = STANDARD.decode(offer["publicKeyB64"].as_str().context("key")?)?;
    let handshake =
        ClientHandshake::start(key.try_into().ok().context("key width")?, Transport::Direct)?;
    let (mut ws, _) = connect_async(offer["endpoint"].as_str().context("endpoint")?).await?;
    ws.send(Message::text(handshake.hello().to_string()))
        .await?;
    let ready = ws.next().await.context("ready")??;
    let mut channel = handshake.accept_ready(&serde_json::from_str(ready.to_text()?)?)?;
    let mut auth = json!({"type":"e2ee_auth","v":2,"transcriptHashB64":channel.transcript_hash_base64(),"deviceToken":offer["deviceToken"]});
    if !capabilities.is_null() {
        auth["clientCapabilities"] = capabilities;
    }
    ws.send(Message::text(channel.seal_text(&auth.to_string())?))
        .await?;
    channel.accept_token_auth(ws.next().await.context("authenticated")??.to_text()?)?;
    let rpc = json!({"id": "fixture", "method": method, "deviceToken":offer["deviceToken"], "params": params});
    ws.send(Message::text(channel.seal_text(&rpc.to_string())?))
        .await?;
    let reply = ws.next().await.context("reply")??;
    Ok(serde_json::from_str(&channel.open_text(reply.to_text()?)?)?)
}

#[tokio::test]
async fn paired_search_refs_obeys_paging_capabilities_and_grant_boundaries() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let repo = tmp.path().join("project");
    fs::create_dir(&repo)?;
    git(
        &repo,
        &["init", "-q", "-b", "main", "--object-format=sha256"],
    )?;
    git(&repo, &["config", "user.name", "Owner"])?;
    git(&repo, &["config", "user.email", "qa@example.invalid"])?;
    git(&repo, &["commit", "--allow-empty", "-qm", "baseline"])?;
    let oid = git(&repo, &["rev-parse", "HEAD"])?;
    for name in ["feature/A", "dupe", "with'quote"] {
        git(&repo, &["branch", name, &oid])?;
    }
    git(&repo, &["tag", "dupe", &oid])?;
    git(
        &repo,
        &[
            "remote",
            "add",
            "team/upstream",
            "https://private.example.invalid/repo",
        ],
    )?;
    for remote in [
        "team/upstream/feature/A",
        "team/upstream/topic/HEAD",
        "unconfigured/main",
    ] {
        git(
            &repo,
            &["update-ref", &format!("refs/remotes/{remote}"), &oid],
        )?;
    }
    git(
        &repo,
        &[
            "symbolic-ref",
            "refs/remotes/team/upstream/HEAD",
            "refs/remotes/team/upstream/feature/A",
        ],
    )?;
    git(&repo, &["pack-refs", "--all", "--prune"])?;
    // A valid loose ref overrides its packed entry in Git's dated projection.
    let late = Command::new("git")
        .arg("-C")
        .arg(&repo)
        .env("GIT_AUTHOR_DATE", "2040-02-02T09:00:00Z")
        .env("GIT_COMMITTER_DATE", "2040-02-02T09:00:00Z")
        .args(["commit", "--allow-empty", "-qm", "new head"])
        .output()?;
    anyhow::ensure!(
        late.status.success(),
        "{}",
        String::from_utf8_lossy(&late.stderr)
    );
    let store = Store::new(profile.clone());
    let project = store.add(&repo)?;
    let private = tmp.path().join("other");
    fs::create_dir(&private)?;
    let other = store.add_as(&private, ProjectKind::Folder)?;
    let link = profile.join("refs.link");
    let mobile = profile.join("refs.mobile");
    let _host = start_with(&profile, &repo, &link, &mobile, &["--share-repo-refs"])?;
    let id = project.runtime_id();
    let call = |selector: &str, q: &str, limit, remote| {
        inspect(
            Offer::read_file(&link).unwrap(),
            RuntimeRequest::RepoSearchRefs {
                selector: selector.into(),
                query: q.into(),
                limit,
                remote,
            },
        )
    };
    let all = call(&id, "", None, false).await?;
    let names = &all["result"]["refs"];
    assert_eq!(
        names,
        &json!([
            "refs/heads/main",
            "refs/heads/dupe",
            "refs/heads/feature/A",
            "refs/heads/with'quote",
            "refs/remotes/team/upstream/feature/A",
            "refs/remotes/team/upstream/topic/HEAD",
            "refs/remotes/unconfigured/main"
        ])
    );
    assert!(!all.to_string().contains("private.example"));
    let remote = call("name:project", "*fEaTuRe?/[A]", None, true).await?;
    assert_eq!(
        remote["result"],
        json!({"namespace":"remote","refs":["refs/remotes/team/upstream/feature/A"],"refDetails":[{"refName":"refs/remotes/team/upstream/feature/A","localBranchName":"feature/A"}],"truncated":false})
    );
    let nested = call(&id, "topic/HEAD", None, true).await?;
    assert_eq!(
        nested["result"]["refDetails"][0]["localBranchName"],
        "topic/HEAD"
    );
    let first = call(&id, "", Some(1), false).await?;
    assert_eq!(first["result"]["refs"], json!(["refs/heads/main"]));
    assert_eq!(first["result"]["truncated"], true);
    assert_eq!(
        call(&id, "missing", Some(1001), false).await?["result"]["truncated"],
        true
    );
    assert_eq!(
        call(&id, "missing", Some(1001), true).await?["result"]["truncated"],
        false
    );
    assert_eq!(
        call(&id, "", Some(0), false).await?["error"]["code"],
        "invalid_limit"
    );
    assert_eq!(
        call(&other.runtime_id(), "", None, false).await?["error"]["code"],
        "permission_denied"
    );
    let params = json!({"repo":id,"query":""});
    let status = inspect(Offer::read_file(&link)?, ruca_remote::Query::Status).await?;
    assert!(
        status["result"]["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!(SEARCH_QUALIFIED_REFS))
    );
    for (raw_limit, ok) in [
        (json!(1.0), true),
        (json!("25"), true),
        (json!(1.5), false),
        (json!(9007199254740992u64), false),
    ] {
        let response = wire(
            &link,
            json!([SEARCH_CANONICAL_REFS]),
            json!({"repo":id,"query":"main","limit":raw_limit}),
        )
        .await?;
        assert_eq!(response["ok"], ok, "{response}");
    }
    let legacy = wire(&link, Value::Null, params.clone()).await?;
    assert_eq!(
        legacy["result"]["refs"],
        json!([
            "main",
            "with'quote",
            "team/upstream/feature/A",
            "team/upstream/topic/HEAD",
            "unconfigured/main"
        ])
    );
    let legacy_names = wire(&link, json!([]), json!({"repo":id,"query":"/fEaTuRe/"})).await?;
    assert_eq!(legacy_names["result"]["refs"], json!([]));
    let legacy_segment = wire(
        &link,
        json!([]),
        json!({"repo":id,"query":"feature/A","namespace":"remote"}),
    )
    .await?;
    assert_eq!(
        legacy_segment["result"]["refs"],
        json!(["team/upstream/feature/A"])
    );
    let qualified = wire(&link, json!([SEARCH_QUALIFIED_REFS]), params.clone()).await?;
    assert_eq!(
        qualified["result"]["refs"],
        json!([
            "main",
            "refs/heads/dupe",
            "refs/heads/feature/A",
            "refs/heads/with'quote",
            "team/upstream/feature/A",
            "team/upstream/topic/HEAD",
            "unconfigured/main"
        ])
    );
    git(&repo, &["branch", "ORIG_HEAD", &oid])?;
    fs::write(repo.join(".git/ORIG_HEAD"), format!("{oid}\n"))?;
    assert_eq!(
        git(
            &repo,
            &[
                "for-each-ref",
                "--format=%(refname:short)",
                "refs/heads/ORIG_HEAD"
            ]
        )?,
        "heads/ORIG_HEAD"
    );
    let ambiguous = json!({"repo":id,"query":"ORIG_HEAD"});
    assert_eq!(
        wire(&link, json!([SEARCH_QUALIFIED_REFS]), ambiguous.clone()).await?["result"]["refs"],
        json!(["refs/heads/ORIG_HEAD"])
    );
    assert_eq!(
        wire(&link, json!([]), ambiguous).await?["result"]["refs"],
        json!([])
    );
    let mobile_deny = wire(&mobile, json!([SEARCH_CANONICAL_REFS]), params.clone()).await?;
    assert_eq!(mobile_deny["error"]["code"], "permission_denied");
    let settings = profile.join("settings.link");
    let _reader = start_with(
        &profile,
        &repo,
        &settings,
        &profile.join("settings.mobile"),
        &["--share-repo-settings", "--share-git"],
    )?;
    assert_eq!(
        wire(&settings, json!([SEARCH_CANONICAL_REFS]), params.clone()).await?["error"]["code"],
        "permission_denied"
    );
    #[cfg(unix)]
    {
        let packed_alias = tmp.path().join("untrusted-packed");
        fs::hard_link(repo.join(".git/packed-refs"), &packed_alias)?;
        assert_eq!(
            call(&id, "", None, false).await?["error"]["code"],
            "permission_denied"
        );
        fs::remove_file(packed_alias)?;
        let alias = repo.join(".git/refs/heads/private");
        std::os::unix::fs::symlink(&private, &alias)?;
        assert_eq!(
            call(&id, "", None, false).await?["error"]["code"],
            "permission_denied"
        );
        fs::remove_file(alias)?;
        let hard = repo.join(".git/refs/heads/hard");
        fs::hard_link(repo.join(".git/refs/heads/main"), &hard)?;
        assert_eq!(
            call(&id, "", None, false).await?["error"]["code"],
            "permission_denied"
        );
        fs::remove_file(hard)?;
    }
    let moved = tmp.path().join("moved");
    if root_pin::try_move_pinned_root(&repo, &moved)? {
        fs::create_dir(&repo)?;
        git(&repo, &["init", "-qb", "replacement"])?;
        assert_eq!(
            call(&id, "", None, false).await?["error"]["code"],
            "permission_denied"
        );
        fs::remove_dir_all(&repo)?;
        fs::rename(&moved, &repo)?;
    }
    store.remove(&repo)?;
    store.add(&repo)?;
    assert_eq!(
        call(&id, "", None, false).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[tokio::test]
async fn search_refs_folder_returns_empty_and_archiving_revokes_access() -> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let folder = tmp.path().join("folder");
    fs::create_dir(&folder)?;
    let store = Store::new(home.clone());
    let project = store.add_as(&folder, ProjectKind::Folder)?;
    let bare = tmp.path().join("bare.git");
    fs::create_dir(&bare)?;
    git(&bare, &["init", "--bare", "-q"])?;
    // A bare repository can be a project, but only its worktrees can be shared.
    store.add_as(&bare, ProjectKind::Git)?;
    let (link, mobile) = (home.join("bare.link"), home.join("bare-mobile.link"));
    assert!(start_with(&home, &bare, &link, &mobile, &["--share-repo-refs"]).is_err());
    let link = home.join("folder.link");
    let _host = start_with(
        &home,
        &folder,
        &link,
        &home.join("mobile.link"),
        &["--share-repo-refs"],
    )?;
    let params = json!({"repo":project.runtime_id(),"query":"","namespace":"remote"});
    assert_eq!(
        wire(&link, json!([]), params.clone()).await?["result"],
        json!({"refs":[],"truncated":false})
    );
    store.set_archived(&project, &folder, true)?;
    assert_eq!(
        wire(&link, json!([]), params).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
