use super::{peer::Peer, *};
use serde_json::json;

#[tokio::test]
async fn shared_project_group_edits_are_atomic_and_hook_previews_use_the_pinned_root() -> Result<()>
{
    let profile = tempdir()?;
    let files = tempdir()?;
    let root = files.path().join("shared");
    fs::create_dir(&root)?;
    fs::write(
        root.join("orca.yaml"),
        "scripts:\n  setup: echo shared\n  archive: echo archive\n",
    )?;
    let store = Store::new(profile.path().to_owned());
    let parent = store.create_group("private-parent", None, None)?;
    let read = store.create_group("Read", Some(parent.id.clone()), None)?;
    let write = store.create_group("Write", None, Some(&root))?;
    let link = profile.path().join("runtime.link");
    let mut launch = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    launch
        .arg("--share-project-group")
        .arg(&read.id)
        .arg("--edit-project-group")
        .arg(&write.id);
    let _host = start_command(launch, profile.path(), "127.0.0.1:0", &link, None, &[])?;
    let mut client = Peer::open(&link).await?;
    let list = client.call("projectGroup.list", json!({})).await?;
    let rows = list["result"]["groups"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|r| r["parentGroupId"].is_null() && r.get("projects").is_none())
    );
    assert!(!list.to_string().contains(&parent.id));
    let hooks = |id: &str| json!({"groupId":id, "background":true});
    let original = client
        .call("projectGroup.checkHooks", hooks(&write.id))
        .await?;
    assert_eq!(original["result"]["setupConfig"]["command"], "echo shared");
    assert_eq!(original["result"]["setupRunPolicy"], "run-by-default");
    let settings = json!({"mode":"override","setupRunPolicy":"ask","commandSourcePolicy":"run-both","scripts":{"setup":"echo local","archive":""}});
    let changed = client.call("projectGroup.update", json!({"groupId":write.id,"updates":{"color":"blue","tabOrder":4.5,"rootProjectOrder":2.25,"hookSettings":settings}})).await?;
    assert_eq!(changed["result"]["group"]["tabOrder"], 4.5);
    assert_eq!(changed["result"]["group"]["rootProjectOrder"], 2.25);
    let check = client
        .call("projectGroup.checkHooks", hooks(&write.id))
        .await?;
    assert_eq!(check["result"]["setupRunPolicy"], "ask");
    assert_eq!(
        check["result"]["setupConfig"],
        json!({"command":"echo shared\n\necho local","source":"both","kind":"setup"})
    );
    let change = |id: &str, p: Value| json!({"groupId":id,"updates":p});
    let batch = json!({"mutations":[change(&write.id,json!({"name":"lost"})),change(&read.id,json!({"name":"hidden"}))]});
    assert_eq!(
        client.call("projectGroup.updateMany", batch).await?["error"]["code"],
        "permission_denied"
    );
    let batch = json!({"mutations":[change(&write.id,json!({"name":"lost"})),change(&write.id,json!({"name":""}))]});
    assert_eq!(
        client.call("projectGroup.updateMany", batch).await?["ok"],
        false
    );
    assert_eq!(
        store
            .groups()?
            .into_iter()
            .find(|g| g.id == write.id)
            .unwrap()
            .name,
        "Write"
    );
    let batch =
        json!({"mutations":[change(&write.id,json!({"rootProjectOrder":null,"color":null}))]});
    let updated = client.call("projectGroup.updateMany", batch).await?;
    let view = &updated["result"]["groups"][0];
    assert_eq!(view["id"], write.id);
    assert!(view.get("rootProjectOrder").is_none() && view["color"].is_null());
    assert_eq!(
        client
            .call("projectGroup.checkHooks", hooks(&parent.id))
            .await?["error"]["code"],
        "permission_denied"
    );
    #[cfg(unix)]
    {
        fs::rename(&root, files.path().join("original"))?;
        fs::create_dir(&root)?;
        fs::write(
            root.join("orca.yaml"),
            "scripts:\n  setup: private replacement\n",
        )?;
        let reply = client
            .call("projectGroup.checkHooks", hooks(&write.id))
            .await?;
        assert_eq!(reply["error"]["code"], "permission_denied");
        assert!(!reply.to_string().contains("private replacement"));
    }
    store.delete_group(&write.id)?;
    let list = client.call("projectGroup.list", json!({})).await?;
    assert_eq!(list["result"]["groups"].as_array().unwrap().len(), 1);
    Ok(())
}

#[tokio::test]
async fn tree_grant_registers_and_removes_only_descendant_group_metadata() -> Result<()> {
    let tmp = tempdir()?;
    let area = orca_workspace::canonical_path(tmp.path())?;
    let store = Store::new(area.join("profile"));
    let root = area.join("root");
    let child = root.join("자료");
    fs::create_dir_all(&child)?;
    fs::write(child.join("notes"), "preserve")?;
    let hidden = store.create_group("Hidden", None, None)?;
    let shared = store.create_group("Team", Some(hidden.id.clone()), Some(&root))?;
    let project = store.add_as(&child, orca_workspace::ProjectKind::Folder)?;
    let link = area.join("tree.link");
    let mut launch = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    launch.arg("--manage-project-group-tree").arg(&shared.id);
    let _host = start_command(
        launch,
        &area.join("profile"),
        "127.0.0.1:0",
        &link,
        None,
        &[],
    )?;
    let mut peer = Peer::open(&link).await?;
    let list = peer.call("projectGroup.list", json!({})).await?;
    assert_eq!(list["result"]["groups"].as_array().unwrap().len(), 1);
    assert!(!list.to_string().contains(&hidden.id));
    let create = "projectGroup.create";
    for invalid in [
        json!({"name":"lost","parentGroupId":hidden.id}),
        json!({"name":"lost","parentGroupId":shared.id,"parentPath":area}),
        json!({"name":"lost","parentGroupId":shared.id,"connectionId":"other"}),
        json!({"name":"lost","parentGroupId":shared.id,"parentPath":root.join("../root")}),
    ] {
        assert_eq!(
            peer.call(create, invalid).await?["error"]["code"],
            "permission_denied"
        );
    }
    #[cfg(unix)]
    {
        let linked = root.join("external");
        std::os::unix::fs::symlink(&area, &linked)?;
        assert_eq!(
            peer.call(
                create,
                json!({"name":"lost","parentGroupId":shared.id,"parentPath":linked})
            )
            .await?["error"]["code"],
            "permission_denied"
        );
    }
    let made = peer.call(create,json!({"name":"Child","parentGroupId":shared.id,"parentPath":child,"createdFrom":"folder-scan"})).await?;
    let row = &made["result"]["group"];
    assert_eq!(row["createdFrom"], "folder-scan");
    assert_eq!(row["parentGroupId"], shared.id);
    let id = row["id"].as_str().unwrap();
    let grandchild = peer
        .call(create, json!({"name":"Nested","parentGroupId":id}))
        .await?;
    let nested = grandchild["result"]["group"]["id"].as_str().unwrap();
    store.move_group_project(&child, Some(nested), None)?;
    assert_eq!(
        peer.call(
            "projectGroup.update",
            json!({"groupId":nested,"updates":{"name":"Renamed"}})
        )
        .await?["result"]["group"]["name"],
        "Renamed"
    );
    assert_eq!(
        peer.call("projectGroup.checkHooks", json!({"groupId":id}))
            .await?["error"]["code"],
        "permission_denied"
    );
    let list = peer.call("projectGroup.list", json!({})).await?;
    assert_eq!(list["result"]["groups"].as_array().unwrap().len(), 3);
    assert!(!list.to_string().contains(&hidden.id));
    for (target, deleted) in [(&hidden.id[..], false), (id, true), (id, false)] {
        assert_eq!(
            peer.call("projectGroup.delete", json!({"groupId":target}))
                .await?["result"]["deleted"],
            deleted
        );
    }
    assert_eq!(store.groups()?.len(), 2);
    assert_eq!(store.list()?, [project]);
    assert_eq!(fs::read(child.join("notes"))?, b"preserve");
    Ok(())
}
