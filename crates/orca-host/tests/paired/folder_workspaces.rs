use super::*;
use orca_remote::RuntimeRequest::{FolderPathStatus, FolderWorkspaces};
use orca_workspace::{folders::Selector, workspace_meta::Patch};
use serde_json::json;

#[tokio::test]
async fn folder_records_and_path_status_are_limited_to_the_explicit_runtime_grant() -> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let root = tmp.path().join("parent");
    let selected = root.join("plain");
    let hidden = tmp.path().join("unshared");
    fs::create_dir_all(&selected)?;
    fs::create_dir(&hidden)?;
    let store = Store::new(home.clone());
    let shared = store.add_as(&selected, ProjectKind::Folder)?;
    let hidden = store.add_as(&hidden, ProjectKind::Folder)?;
    let group = store.create_group("Shared group", None, Some(&shared.path))?;
    let unrelated = store.create_group("Unrelated group", None, Some(&shared.path))?;
    store.move_group_project(&shared.path, Some(&group.id), None)?;
    let main = store.workspaces(&shared, false)?.remove(0);
    store.workspace_metadata(
        &shared,
        &main,
        Patch {
            name: Some("Saved label".into()),
            comment: Some("explicitly shared note".into()),
            status: Some("review".into()),
            pinned: Some(true),
            unread: Some(true),
            order: Some(7),
        },
    )?;
    store.set_archived(&shared, &shared.path, true)?;
    let disabled_link = home.join("disabled");
    let disabled = start(
        &home,
        "127.0.0.1:0",
        &disabled_link,
        None,
        false,
        &[("--share-files", &hidden.path)],
    )?;
    assert_eq!(
        inspect(Offer::read_file(&disabled_link)?, FolderWorkspaces).await?["error"]["code"],
        "permission_denied"
    );
    drop(disabled);
    let link = home.join("runtime");
    let mobile = home.join("mobile");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[("--share-folder", &shared.path)],
    )?;
    let read = |r| inspect(Offer::read_file(&link).unwrap(), r);
    let list = read(FolderWorkspaces).await?;
    let rows = list["result"]["folderWorkspaces"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row["name"], "Saved label");
    assert_eq!(row["comment"], "explicitly shared note");
    assert_eq!(row["isArchived"], true);
    assert_eq!(row["isUnread"], true);
    assert_eq!(row["isPinned"], true);
    assert_eq!(row["workspaceStatus"], "review");
    assert_eq!(row["sortOrder"], 7);
    assert_eq!(row["projectGroupId"], group.id);
    assert_eq!(row["folderPath"], json!(shared.path));
    let id = row["id"].as_str().unwrap();
    let by_id = || {
        FolderPathStatus(Selector::FolderWorkspace {
            folder_workspace_id: id.into(),
        })
    };
    let by_group = |id: &str| {
        FolderPathStatus(Selector::ProjectGroup {
            project_group_id: id.into(),
        })
    };
    let by_path = |p: &Path| {
        FolderPathStatus(Selector::Path {
            path: p.to_owned(),
            connection_id: None,
        })
    };
    for request in [by_id(), by_group(&group.id), by_path(&shared.path)] {
        assert_eq!(
            read(request).await?["result"]["status"],
            json!({"path":shared.path,"exists":true})
        );
    }
    for request in [
        by_group(&unrelated.id),
        by_path(&hidden.path),
        by_path(&root),
        by_path(&shared.path.join("child")),
        by_path(&home),
        by_path(&tmp.path().join("missing")),
    ] {
        let response = read(request).await?;
        assert_eq!(response["error"]["code"], "permission_denied");
        assert!(!response.to_string().contains(hidden.path.to_str().unwrap()));
    }
    let status = read(FolderPathStatus(Selector::Path {
        path: shared.path.clone(),
        connection_id: Some("other-host".into()),
    }))
    .await?;
    assert_eq!(status["result"]["status"]["reason"], "unavailable");
    fs::remove_dir(&selected)?;
    assert_eq!(
        read(by_id()).await?["result"]["status"]["reason"],
        "missing"
    );
    assert_eq!(
        read(FolderWorkspaces).await?["result"]["folderWorkspaces"],
        json!(rows)
    );
    fs::write(&selected, "unrelated contents")?;
    assert_eq!(
        read(by_id()).await?["result"]["status"]["reason"],
        "not-directory"
    );
    fs::remove_file(&selected)?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&hidden.path, &selected)?;
        assert_eq!(
            read(by_id()).await?["result"]["status"]["reason"],
            "unavailable"
        );
        fs::remove_file(&selected)?;
        fs::rename(&root, tmp.path().join("moved"))?;
        std::os::unix::fs::symlink(&hidden.path, &root)?;
        assert_eq!(
            read(by_id()).await?["result"]["status"]["reason"],
            "unavailable"
        );
        fs::remove_file(&root)?;
        fs::rename(tmp.path().join("moved"), &root)?;
    }
    let code = fs::read_to_string(mobile)?;
    let mut offer: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD.decode(code.trim().strip_prefix("ruca://pair?code=").unwrap())?,
    )?;
    offer["scope"] = json!("runtime");
    let forged = format!(
        "ruca://pair?code={}",
        URL_SAFE_NO_PAD.encode(offer.to_string())
    );
    for request in [by_id(), FolderWorkspaces] {
        assert_eq!(
            inspect(Offer::read(forged.as_bytes())?, request).await?["error"]["code"],
            "permission_denied"
        );
    }
    fs::create_dir(&selected)?;
    store.remove(&shared.path)?;
    assert_eq!(read(by_id()).await?["error"]["code"], "permission_denied");
    assert_eq!(
        read(FolderWorkspaces).await?["result"]["folderWorkspaces"],
        json!([])
    );
    Ok(())
}
