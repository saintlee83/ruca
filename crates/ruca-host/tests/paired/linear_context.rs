use super::{peer::Peer, *};
use ruca_workspace::references::Edit;
use serde_json::json;

const METHOD: &str = "linear.resolveCurrentIssue";

#[tokio::test]
async fn selected_issue_is_limited_to_live_registered_roots() -> Result<()> {
    let tmp = tempdir()?;
    let path = ruca_workspace::canonical_path(tmp.path())?;
    let home = path.join("profile");
    let store = Store::new(home.clone());
    fs::create_dir(&home)?;
    let repo = path.join("repo");
    let folder = path.join("folder");
    fs::create_dir(&repo)?;
    fs::create_dir(&folder)?;
    let run_git = |args: &[&str]| -> Result<()> {
        let out = Command::new("git")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", path.join("empty-git-config"))
            .arg("-C")
            .arg(&repo)
            .args(args)
            .output()?;
        anyhow::ensure!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(())
    };
    run_git(&["init", "-q"])?;
    run_git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.invalid",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "--allow-empty",
        "-qm",
        "base",
    ])?;
    let git = store.add_as(&repo, ProjectKind::Git)?;
    let ws = store.workspaces(&git, false)?.pop().unwrap();
    let selected = "https://linear.app/team/issue/t-7/title";
    store.update_reference(&git, &ws, selected, Edit::Attach)?;
    store.add_as(&folder, ProjectKind::Folder)?;
    let nested = repo.join("nested");
    fs::create_dir(&nested)?;
    store.add_as(&nested, ProjectKind::Folder)?;
    let sub = repo.join("sub");
    fs::create_dir(&sub)?;
    let key = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
    let primary = json!({"provider":"linear","type":"issue","number":0,"url":"https://linear.app/other/issue/F-1","title":"private title","linearIdentifier":"F-1"});
    let mut attachment = primary.clone();
    attachment["linearWorkspaceId"] = json!(key);
    attachment["linearOrganizationUrlKey"] = json!("other");
    let folder_id = store.folder_registration(&folder)?.folder_workspace_id;
    let update = |items: Value| -> Result<()> {
        store.update_folder_as_owner(serde_json::from_value(
            json!({"folderWorkspaceId":folder_id,
            "updates":{"linkedItems":items,"linkedTask":primary}}),
        )?)?;
        Ok(())
    };
    update(json!([attachment]))?;

    let off = home.join("disabled.link");
    let _off = start(&home, "127.0.0.1:0", &off, None, false, &[])?;
    assert_eq!(
        Peer::open(&off)
            .await?
            .call(METHOD, json!({"cwd":repo}))
            .await?["error"]["code"],
        "permission_denied"
    );
    let link = home.join("desktop.link");
    let mobile = home.join("mobile.link");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[
            ("--share-linear-context", &repo),
            ("--share-linear-context", &folder),
            ("--share-worktree-ps", &repo),
        ],
    )?;
    let mut peer = Peer::open(&link).await?;
    let caps = peer.call("status.get", json!({})).await?;
    assert!(
        caps["result"]["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("linear.resolveCurrentIssue.v1"))
    );
    let phone = MobileProfile::prepare(&fs::read_to_string(mobile)?)?
        .finish()
        .await?;
    assert!(
        !phone.inspect(Query::Status).await?["result"]["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("linear.resolveCurrentIssue.v1"))
    );
    let mobile = serde_json::to_value(&phone)?;
    let mut mobile_peer = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(
            mobile["code"].as_str().unwrap().as_bytes(),
            "mobile",
        )?,
        false,
    )
    .await?;
    // A linked workspace does not imply access to the provider's issue body,
    // its team or any changes, even when the client bypasses capability checks.
    for method in [
        "linear.issueContext",
        "linear.createIssue",
        "linear.issueCreate",
        "linear.createProject",
        "linear.updateIssue",
        "linear.saveIssue",
        "linear.issueAttachLink",
        "linear.issueRelationWrite",
    ] {
        for caller in [&mut peer, &mut mobile_peer] {
            assert_eq!(
                caller
                    .call(method, json!({"workspaceId":uuid::Uuid::new_v4()}))
                    .await?["error"]["code"],
                "permission_denied",
                "{method}"
            );
        }
    }
    for (method, params) in [
        (METHOD, json!({"cwd":repo})),
        (
            "linear.issueUpdateTask",
            json!({"current":true,"context":{"cwd":repo},"operation":"dueDate","dueDate":null}),
        ),
        (
            "linear.issueSetState",
            json!({"current":true,"context":{"cwd":repo},"to":"Done"}),
        ),
        (
            "linear.issueAddComment",
            json!({"current":true,"context":{"cwd":repo},"body":"private"}),
        ),
    ] {
        assert_eq!(
            mobile_peer.call(method, params).await?["error"]["code"],
            "permission_denied"
        );
    }
    assert_eq!(
        peer.call(METHOD, json!({"cwd":sub})).await?["error"]["code"],
        "linear_no_linked_issue"
    );
    store.update_reference(&git, &ws, selected, Edit::Select)?;
    let expected = json!({"identifier":"T-7","organizationUrlKey":"team","worktreeId":format!("{}::{}",git.runtime_id(),repo.display()),"worktreePath":repo});
    assert_eq!(
        peer.call(METHOD, json!({"cwd":sub})).await?["result"],
        expected
    );
    assert_eq!(
        peer.call(
            METHOD,
            json!({"cwd":sub,"terminalHandle":uuid::Uuid::new_v4()})
        )
        .await?["result"],
        expected
    );
    for hint in [
        json!({"cwd":repo,"remote":true}),
        json!({"worktreeId":expected["worktreeId"]}),
        json!({"cwd":repo,"terminalHandle":uuid::Uuid::new_v4(),"worktreeId":expected["worktreeId"]}),
        json!({"cwd":nested}),
        json!({"cwd":repo.join(".git")}),
        json!({"cwd":repo.join("sub").join("..").join("sub")}),
        json!({"cwd":home}),
        json!({"cwd":repo.join("absent")}),
    ] {
        assert_eq!(
            peer.call(METHOD, hint).await?["error"]["code"],
            "linear_issue_required"
        );
    }
    #[cfg(unix)]
    {
        let alias = repo.join("alias");
        std::os::unix::fs::symlink(&sub, &alias)?;
        assert_eq!(
            peer.call(METHOD, json!({"cwd":alias})).await?["error"]["code"],
            "linear_issue_required"
        );
    }
    assert_eq!(
        peer.call(METHOD, json!({"cwd":repo,"worktreeId":"other"}))
            .await?["error"]["code"],
        "linear_permission_denied"
    );
    assert_eq!(
        peer.call(METHOD, json!({"cwd":repo,"save":true})).await?["error"]["code"],
        "invalid_params"
    );
    assert_eq!(
        peer.call(
            "linear.issueUpdateTask",
            json!({"current":true,"context":{"cwd":repo},"operation":"priority","priority":4})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call("linear.issueSetState", json!({})).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(
            "linear.issueAddComment",
            json!({"current":true,"context":{"cwd":repo},"body":"write without grant"})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    // A second one does not end what works with the first.
    let second = "https://linear.app/other/issue/T-8";
    store.update_reference(&git, &ws, second, Edit::Select)?;
    assert_eq!(
        peer.call(METHOD, json!({"cwd":sub})).await?["result"],
        expected
    );
    let ps = peer.call("worktree.ps", json!({})).await?;
    assert_eq!(ps["result"]["worktrees"][0]["linkedLinearIssue"], "T-7");
    store.update_reference(&git, &ws, selected, Edit::Deselect)?;
    let next = peer.call(METHOD, json!({"cwd":sub})).await?;
    assert_eq!(next["result"]["identifier"], "T-8");
    let record = peer.call(METHOD, json!({"cwd":folder})).await?["result"].clone();
    assert_eq!(
        record,
        json!({"identifier":"F-1","workspaceId":key,"organizationUrlKey":"other","worktreePath":folder,"worktreeId":format!("folder:{folder_id}")})
    );
    assert_eq!(
        peer.call(
            METHOD,
            json!({"cwd":folder,"worktreeId":format!("folder:{folder_id}")})
        )
        .await?["result"],
        record
    );
    assert_eq!(
        peer.call(METHOD, json!({"cwd":folder,"worktreeId":folder_id}))
            .await?["result"],
        record
    );
    let mut second = attachment.clone();
    second["linearWorkspaceId"] = json!(uuid::Uuid::new_v4());
    update(json!([attachment, second]))?;
    let conflicted = peer.call(METHOD, json!({"cwd":folder})).await?;
    assert_eq!(conflicted["result"]["identifier"], "F-1");
    assert!(conflicted["result"].get("workspaceId").is_none());
    assert!(
        matches!(store.current_linear_write_issue(&folder,&folder),Err(e) if e.kind()==std::io::ErrorKind::PermissionDenied)
    );
    attachment["linearOrganizationUrlKey"] = json!("wrong-org");
    update(json!([attachment]))?;
    assert!(
        peer.call(METHOD, json!({"cwd":folder})).await?["result"]
            .get("workspaceId")
            .is_none()
    );
    #[cfg(unix)]
    {
        let moved = path.join("original");
        fs::rename(&folder, &moved)?;
        fs::create_dir(&folder)?;
        assert_eq!(
            peer.call(METHOD, json!({"cwd":folder})).await?["error"]["code"],
            "linear_issue_required"
        );
        fs::remove_dir(&folder)?;
        fs::rename(moved, &folder)?;
    }
    store.remove(&folder)?;
    store.add_as(&folder, ProjectKind::Folder)?;
    assert_eq!(
        peer.call(METHOD, json!({"cwd":folder})).await?["error"]["code"],
        "linear_issue_required"
    );
    assert!(!home.join("sessions").exists());
    Ok(())
}
