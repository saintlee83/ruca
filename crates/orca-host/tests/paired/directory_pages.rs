use super::{peer::Peer, *};
use serde_json::json;

const METHOD: &str = "files.readDir";

fn page(root: &Path, path: &str, after: Option<&str>) -> Value {
    let mut params = json!({"worktree":root,"relativePath":path,"limit":1});
    if let Some(name) = after {
        params["after"] = json!({"name":name,"isDirectory":false});
    }
    params
}
fn names(reply: &Value) -> Vec<&str> {
    reply["result"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn directory_pages_hold_one_connection_and_recheck_folder_and_watch_authority() -> Result<()>
{
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let root = tmp.path().join("project");
    let dir = root.join("assets");
    fs::create_dir_all(&dir)?;
    let store = Store::new(home.clone());
    let root = store.add_as(&root, ProjectKind::Folder)?.path;
    for name in ["a", "b", "c", "d"] {
        fs::write(dir.join(name), b"")?;
    }
    let link = home.join("runtime");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command.arg("--watch-files").arg(&root).arg("assets");
    let _host = start_command(
        command,
        &home,
        "127.0.0.1:0",
        &link,
        None,
        &[("--share-files", &root)],
    )?;
    let mut a = Peer::open(&link).await?;
    let mut b = Peer::open(&link).await?;
    let status = a.call(Query::Status.method(), json!({})).await?;
    assert!(
        status["result"]["capabilities"]
            .as_array()
            .unwrap()
            .contains(&"files.readDir.paged.v1".into())
    );
    let first = page(&root, "assets", None);
    let after = page(&root, "assets", Some("a"));
    assert_eq!(names(&a.call(METHOD, first.clone()).await?), ["a"]);
    fs::remove_file(dir.join("b"))?;
    fs::write(dir.join("aa"), b"")?;
    assert_eq!(names(&a.call(METHOD, after.clone()).await?), ["b"]);
    assert_eq!(names(&b.call(METHOD, after.clone()).await?), ["aa"]);
    a.call(METHOD, first.clone()).await?;
    assert_eq!(names(&a.call(METHOD, after.clone()).await?), ["aa"]);
    let mut end = after.clone();
    end["limit"] = 5000.into();
    let last = b.call(METHOD, end).await?;
    assert_eq!(last["result"]["hasMore"], false);
    drop(b);
    fs::remove_file(dir.join("aa"))?;
    let mut fresh = Peer::open(&link).await?;
    assert_eq!(names(&fresh.call(METHOD, after.clone()).await?), ["c"]);
    assert_eq!(names(&a.call(METHOD, after.clone()).await?), ["aa"]);
    let mut watcher = Peer::open(&link).await?;
    watcher
        .send(
            "watch",
            "files.watch",
            json!({"worktree":root,"batchCadence":"interval"}),
        )
        .await?;
    assert_eq!(watcher.recv().await?["result"]["type"], "starting");
    assert_eq!(watcher.recv().await?["result"]["type"], "ready");
    fs::write(dir.join("ab"), b"")?;
    assert_eq!(watcher.recv().await?["result"]["type"], "changed");
    assert_eq!(names(&a.call(METHOD, after.clone()).await?), ["ab"]);
    assert_eq!(names(&fresh.call(METHOD, after.clone()).await?), ["ab"]);
    drop(watcher);
    fs::rename(&dir, root.join("old-assets"))?;
    fs::create_dir(&dir)?;
    fs::write(dir.join("y"), b"")?;
    fs::write(dir.join("z"), b"")?;
    let replaced = a.call(METHOD, after.clone()).await?;
    assert_eq!(names(&replaced), ["y"]);
    assert_eq!(replaced["result"]["total"], 2);
    store.add_as(&dir, ProjectKind::Folder)?;
    assert_eq!(
        a.call(METHOD, after.clone()).await?["error"]["code"],
        "permission_denied"
    );
    fs::remove_file(dir.join("y"))?;
    fs::write(dir.join("x"), b"")?;
    store.remove(&dir)?;
    assert_eq!(names(&a.call(METHOD, after.clone()).await?), ["x"]);
    a.call(METHOD, first).await?;
    store.remove(&root)?;
    assert_eq!(
        a.call(METHOD, after).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn directory_pages_refuse_outsize_json_without_closing_the_encrypted_socket() -> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let root = tmp.path().join("work");
    fs::create_dir(&root)?;
    for i in 0..3000 {
        fs::write(root.join(format!("{i:04}-{}", "\u{1}".repeat(240))), b"")?;
    }
    let store = Store::new(home.clone());
    let root = store.add_as(&root, ProjectKind::Folder)?.path;
    let link = home.join("runtime");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[("--share-files", &root)],
    )?;
    let mut a = Peer::open(&link).await?;
    for (limit, expected) in [
        (None, "result_too_large"),
        (Some(5000), "result_too_large"),
        (Some(5001), "invalid_params"),
        (Some(0), "invalid_params"),
    ] {
        let mut p = json!({"worktree":root,"relativePath":""});
        if let Some(n) = limit {
            p["limit"] = n.into();
        }
        assert_eq!(a.call(METHOD, p).await?["error"]["code"], expected);
    }
    let out = a.call(METHOD, page(&root, "", None)).await?;
    assert_eq!(out["result"]["total"], 3000);
    assert_eq!(names(&out).len(), 1);
    assert_eq!(out["result"]["hasMore"], true);
    Ok(())
}

#[tokio::test]
async fn directory_pages_list_more_than_ten_thousand_in_cursor_order_across_changes() -> Result<()>
{
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let root = tmp.path().join("large");
    fs::create_dir_all(root.join("dir10"))?;
    fs::create_dir(root.join("dir2"))?;
    for n in (0..10_025).rev() {
        fs::write(root.join(format!("f{n}")), b"")?;
    }
    fs::write(root.join(".orca-create-stage-private"), b"")?;
    let store = Store::new(home.clone());
    let root = store.add_as(&root, ProjectKind::Folder)?.path;
    let link = home.join("pairing");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[("--share-files", &root)],
    )?;
    let mut peer = Peer::open(&link).await?;
    let mut req = json!({"worktree":root,"relativePath":""});
    let error = peer.call(METHOD, req.clone()).await?;
    assert_eq!(error["error"]["code"], "result_too_large");
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .ends_with("too many to list over a remote connection.")
    );
    req["limit"] = 5000.into();
    let first = peer.call(METHOD, req.clone()).await?;
    assert_eq!(first["result"]["total"], 10027);
    assert_eq!(first["result"]["hasMore"], true);
    assert_eq!(names(&first).get(..2), Some(["dir2", "dir10"].as_slice()));
    let mut all: Vec<String> = names(&first).into_iter().map(str::to_owned).collect();
    assert_eq!(all.last().unwrap(), "f4997");
    fs::remove_file(root.join("f6000"))?;
    fs::write(root.join("f11000"), b"")?;
    req["after"] = json!({"name":"f4997","isDirectory":false});
    let second = peer.call(METHOD, req.clone()).await?;
    assert_eq!(second["result"]["hasMore"], true);
    all.extend(names(&second).into_iter().map(str::to_owned));
    assert_eq!(all.last().unwrap(), "f9997");
    req["after"] = json!({"name":"f9997","isDirectory":false});
    let end = peer.call(METHOD, req.clone()).await?;
    assert_eq!(end["result"]["hasMore"], false);
    all.extend(names(&end).into_iter().map(str::to_owned));
    let wanted: Vec<String> = ["dir2".into(), "dir10".into()]
        .into_iter()
        .chain((0..10025).map(|n| format!("f{n}")))
        .collect();
    assert_eq!(all, wanted);
    let mut fresh = Peer::open(&link).await?;
    req["after"] = json!({"name":"f6000","isDirectory":false});
    req["limit"] = 1.into();
    let next = fresh.call(METHOD, req.clone()).await?;
    assert_eq!(names(&next), ["f6001"]);
    assert_eq!(next["result"]["total"], 10027);
    store.remove(&root)?;
    assert_eq!(
        fresh.call(METHOD, req).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
