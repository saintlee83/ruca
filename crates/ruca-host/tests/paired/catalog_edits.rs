use super::{peer::Peer, *};
use ruca_remote::RuntimeRequest;
use serde_json::json;

#[tokio::test]
async fn partial_order_preserves_unshared_slots_and_stale_grants_cannot_remove_replacements()
-> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let store = Store::new(profile.clone());
    let add = |name: &str| -> Result<_> {
        let path = tmp.path().join(name);
        fs::create_dir(&path)?;
        Ok(store.add_as(&path, ProjectKind::Folder)?)
    };
    let a = add("first")?;
    let fixed = add("private")?;
    let b = add("last")?;
    let id = a.runtime_id();
    let other = b.runtime_id();
    fs::write(a.path.join("keep"), "owner data")?;
    let link = profile.join("link");
    let mobile = profile.join("mobile");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[
            ("--edit-project-list", &a.path),
            ("--edit-project-list", &b.path),
            ("--allow-activate-worktree", &a.path),
            ("--allow-unregister-project", &a.path),
        ],
    )?;
    let mut peer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
        false,
    )
    .await?;
    let hide = "repo.setHidden";
    let req = json!({"repo":id,"hidden":true});
    assert_eq!(
        phone.call(hide, req.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let list = "repo.list";
    let snapshot =
        peer.call(list, json!({"afterSnapshotId":null})).await?["result"]["snapshotId"].clone();
    let hidden = peer.call(hide, req.clone()).await?["result"].clone();
    assert!(hidden["repo"]["hiddenAt"].is_number(), "{hidden}");
    assert_eq!(peer.call(hide, req).await?["result"], hidden);
    let after = peer.call(list, json!({"afterSnapshotId":snapshot})).await?;
    assert_ne!(after["result"]["snapshotId"], snapshot);
    assert_eq!(
        after["result"]["repos"][0]["hiddenAt"],
        hidden["repo"]["hiddenAt"]
    );
    assert_eq!(
        peer.call("repo.show", json!({"repo":id})).await?["result"]["repo"]["hiddenAt"],
        hidden["repo"]["hiddenAt"]
    );
    assert_eq!(
        peer.call(hide, json!({"repo":fixed.runtime_id(),"hidden":true}))
            .await?["error"]["code"],
        "permission_denied"
    );
    let query = |r| inspect(Offer::read_file(&link).unwrap(), r);
    assert_eq!(
        query(RuntimeRequest::RepoHidden {
            repo: id.clone(),
            hidden: false
        })
        .await?["result"]["hidden"],
        false
    );
    for bad in [
        json!([other, other]),
        json!([other, fixed.runtime_id()]),
        json!([]),
    ] {
        assert_eq!(
            peer.call("repo.reorder", json!({"orderedIds":bad})).await?["ok"],
            false
        );
    }
    let ordered = vec![other.clone(), id.clone()];
    assert_eq!(
        query(RuntimeRequest::RepoReorder(ordered.clone())).await?["result"]["orderedIds"],
        json!(ordered)
    );
    assert_eq!(store.list()?, vec![b.clone(), fixed, a.clone()]);
    assert_eq!(
        query(RuntimeRequest::WorktreeActivate(
            a.path.to_string_lossy().into_owned()
        ))
        .await?["result"]["activated"],
        true
    );
    assert_eq!(store.selected_workspace()?.0, a);
    assert_eq!(
        query(RuntimeRequest::RepoUnregister(other)).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        query(RuntimeRequest::RepoUnregister(id.clone())).await?["result"]["removed"],
        true
    );
    assert_eq!(fs::read_to_string(a.path.join("keep"))?, "owner data");
    assert!(store.selected_workspace().is_err());
    store.add_as(&a.path, ProjectKind::Folder)?;
    let before = store.list()?;
    for (method, params) in [
        ("repo.rm", json!({"repo":id})),
        (hide, json!({"repo":id,"hidden":true})),
        ("repo.reorder", json!({"orderedIds":ordered})),
        ("worktree.activate", json!({"worktree":a.path})),
    ] {
        assert_eq!(
            peer.call(method, params).await?["error"]["code"],
            "permission_denied"
        );
    }
    assert_eq!(store.list()?, before);
    Ok(())
}
