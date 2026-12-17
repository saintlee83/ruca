use super::*;
use ruca_remote::RuntimeRequest;
use ruca_workspace::workspace_meta::Patch;
use serde_json::json;

fn request(limit: Option<u64>, after: Option<String>, delta: bool) -> RuntimeRequest {
    RuntimeRequest::WorktreePs {
        limit,
        snapshot: true,
        after,
        delta,
        include_agent_wait: true,
    }
}

#[tokio::test]
async fn scoped_ps_snapshots_follow_metadata_and_registration() -> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    fs::create_dir(&home)?;
    let store = Store::new(home.clone());
    let mut projects = Vec::new();
    for n in ["first", "second", "secret"] {
        let path = tmp.path().join(n);
        fs::create_dir(&path)?;
        projects.push(store.add_as(&path, ProjectKind::Folder)?);
    }
    let link = home.join("grant.link");
    let mobile = home.join("mobile.link");
    let disabled = start(
        &home,
        "127.0.0.1:0",
        &home.join("off.link"),
        None,
        false,
        &[],
    )?;
    let denied = inspect(
        Offer::read_file(&home.join("off.link"))?,
        request(None, None, false),
    )
    .await?;
    assert_eq!(denied["error"]["code"], "permission_denied");
    drop(disabled);
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[
            ("--share-worktree-ps", &projects[0].path),
            ("--share-worktree-ps", &projects[1].path),
        ],
    )?;
    let get = |r| inspect(Offer::read_file(&link).unwrap(), r);
    let status = get(Query::Status.into()).await?;
    assert!(
        status["result"]["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("worktree.ps.v1"))
    );
    let phone = MobileProfile::prepare(&fs::read_to_string(mobile)?)?
        .finish()
        .await?;
    assert!(
        !phone.inspect(Query::Status).await?["result"]["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("worktree.ps.v1"))
    );
    assert_eq!(
        get(request(Some(0), None, false)).await?["error"]["code"],
        "invalid_params"
    );
    assert_eq!(
        get(request(None, Some(String::new()), true)).await?["error"]["code"],
        "invalid_params"
    );
    let limited = get(request(Some(1), None, false)).await?;
    assert_eq!(limited["result"]["truncated"], true);
    assert_eq!(limited["result"]["totalCount"], 2);
    let page = get(request(None, None, false)).await?["result"].clone();
    assert_eq!(page["worktrees"][0]["path"], json!(projects[0].path));
    assert!(!page.to_string().contains("secret"));
    assert!(!home.join("sessions").exists());
    let id = page["snapshotId"].as_str().unwrap();
    assert_eq!(
        get(request(None, Some(id.into()), true)).await?["result"],
        json!({"unchanged":true,"snapshotId":id})
    );
    let w = store.workspaces(&projects[1], false)?.pop().unwrap();
    store.workspace_metadata(
        &projects[1],
        &w,
        Patch {
            pinned: Some(true),
            ..Default::default()
        },
    )?;
    let update = get(request(None, Some(id.into()), true)).await?;
    let patch = &update["result"];
    assert_eq!(patch["baseSnapshotId"], id);
    assert_eq!(patch["rowsFromBase"][0]["path"], json!(w.path));
    assert_eq!(patch["rowsFromBase"][1], 0);
    let first = &projects[0];
    store.remove(&first.path)?;
    store.add_as(&first.path, ProjectKind::Folder)?;
    let single = get(request(None, None, false)).await?;
    assert_eq!(single["result"]["totalCount"], 1);
    let second = &projects[1].path;
    if root_pin::try_move_pinned_root(second, &tmp.path().join("original"))? {
        fs::create_dir(second)?;
    } else {
        // The OS kept the root in place. Revoke the original registration independently.
        store.remove(second)?;
        store.add_as(second, ProjectKind::Folder)?;
    }
    let none = get(request(None, None, false)).await?;
    assert_eq!(none["result"]["totalCount"], 0);
    assert_eq!(none["result"]["worktrees"], json!([]));
    Ok(())
}
