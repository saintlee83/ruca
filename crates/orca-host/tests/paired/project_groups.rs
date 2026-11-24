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
