use super::{peer::Peer, *};
use ruca_transport::offer::ParsedOffer;
use serde_json::json;

#[tokio::test]
async fn folder_relink_reconnects_only_the_approved_registration_and_replays_the_receipt()
-> Result<()> {
    let tmp = tempdir()?;
    let root = ruca_workspace::canonical_path(tmp.path())?;
    let home = root.join("private");
    // The base64url prefix of a valid catalog ID can begin with a hyphen.
    let old = (0..10_000)
        .map(|n| root.join(format!("previous-{n}")))
        .find(|p| {
            ruca_workspace::Project {
                path: p.to_owned(),
                name: String::new(),
                kind: ProjectKind::Folder,
            }
            .runtime_id()
            .starts_with('-')
        })
        .unwrap();
    let to = root.join("moved");
    let hidden = root.join("other");
    fs::create_dir(&old)?;
    fs::create_dir(&hidden)?;
    fs::write(old.join("notes"), b"same bytes")?;
    let store = Store::new(home.clone());
    store.add_as(&old, ProjectKind::Folder)?;
    let id = store.folders()?.rows.pop().unwrap().id;
    assert!(id.starts_with('-'));
    fs::rename(&old, &to)?;
    let pairing = home.join("direct");
    let mobile = home.join("mobile");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.arg("--allow-relink-folder").arg(&id).arg(&to);
    let _host = start_command(
        cmd,
        &home,
        "127.0.0.1:0",
        &pairing,
        Some(&mobile),
        &[("--edit-folder", &old)],
    )?;
    let mut a = Peer::open(&pairing).await?;
    let mut b = Peer::open(&pairing).await?;
    let mut phone = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
        false,
    )
    .await?;
    let method = "folderWorkspace.update";
    let req = json!({"folderWorkspaceId":id,"requireUniqueId":true,"updates":{"folderPath":to}});
    let wrong = json!({"folderWorkspaceId":id,"updates":{"folderPath":hidden}});
    assert_eq!(
        phone.call(method, req.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        a.call(method, wrong).await?["error"]["code"],
        "permission_denied"
    );
    let caps = a.call(Query::Status.method(), json!({})).await?;
    assert!(
        caps["result"]["capabilities"]
            .as_array()
            .unwrap()
            .contains(&"ruca.folderRelink.v1".into())
    );
    let (left, right) = tokio::try_join!(a.call(method, req.clone()), b.call(method, req.clone()))?;
    assert_eq!(left["result"]["folderWorkspace"]["folderPath"], json!(to));
    assert_eq!(left["result"]["folderWorkspace"]["id"], id);
    assert_eq!(left["result"], right["result"]);
    let edit = json!({"folderWorkspaceId":id,"updates":{"comment":"private edit"}});
    store.update_folder_as_owner(serde_json::from_value(edit.clone())?)?;
    assert_eq!(a.call(method, req.clone()).await?["result"], left["result"]);
    assert_eq!(
        a.call(method, edit).await?["error"]["code"],
        "permission_denied"
    );
    fs::create_dir(&old)?;
    store.add_as(&old, ProjectKind::Folder)?;
    assert_eq!(
        a.call("folderWorkspace.list", json!({})).await?["result"]["folderWorkspaces"],
        json!([])
    );
    assert_eq!(a.call(method, req.clone()).await?["result"], left["result"]);
    store.remove(&to)?;
    store.add_as(&to, ProjectKind::Folder)?;
    assert_eq!(
        a.call(method, req).await?["error"]["code"],
        "permission_denied"
    );
    // Once the moved registration is gone, a later registration may regain the historical default ID.
    // Its catalog generation must still invalidate the old metadata read and edit approvals.
    store.remove(&old)?;
    store.add_as(&old, ProjectKind::Folder)?;
    assert_eq!(
        a.call("folderWorkspace.list", json!({})).await?["result"]["folderWorkspaces"],
        json!([])
    );
    assert_eq!(
        a.call(
            method,
            json!({"folderWorkspaceId":id,"updates":{"comment":"forbidden"}})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(fs::read(to.join("notes"))?, b"same bytes");
    Ok(())
}
