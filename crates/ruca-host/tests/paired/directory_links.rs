use super::{peer::Peer, *};
use serde_json::json;
use std::os::unix::fs::symlink;

const METHOD: &str = "files.readDir";

fn entry<'a>(page: &'a Value, name: &str) -> &'a Value {
    page["result"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == name)
        .unwrap()
}

#[tokio::test]
async fn directory_links_classify_only_granted_directories_on_the_paired_connection() -> Result<()>
{
    let tmp = tempdir()?;
    let home = tmp.path().join("private");
    let root = tmp.path().join("work");
    let listing = root.join("assets");
    for dir in [
        "assets",
        "permitted/deep",
        "nested",
        "git-root/.git",
        "renamed-stage",
        "new-workspace",
    ] {
        fs::create_dir_all(root.join(dir))?;
    }
    fs::write(root.join("renamed-stage/.orca-create-stage-payload"), b"")?;
    fs::write(root.join("text"), b"hello")?;
    let store = Store::new(home.clone());
    let root = store.add_as(&root, ProjectKind::Folder)?.path;
    store.add_as(&root.join("nested"), ProjectKind::Folder)?;
    for (name, target) in [
        ("alias", "../permitted"),
        ("chain", "alias/deep/.."),
        ("current", "."),
        ("file", "../text"),
        ("broken", "gone"),
        ("outside", "../../outside"),
        ("return", "../../work/permitted"),
        ("nested", "../nested"),
        ("cross", "../nested/../permitted"),
        ("subgit", "../git-root"),
        ("stage", "../renamed-stage"),
        ("admin", "../git-root/.git"),
        ("cycle-a", "cycle-b"),
        ("cycle-b", "cycle-a"),
        ("later", "../new-workspace"),
    ] {
        symlink(target, listing.join(name))?;
    }
    symlink(root.join("permitted"), listing.join("absolute"))?;
    symlink(
        tmp.path().join("outside"),
        listing.join("external-absolute"),
    )?;
    for i in 0..17 {
        let target = if i == 16 {
            "../permitted".into()
        } else {
            format!("hop{}", i + 1)
        };
        symlink(target, listing.join(format!("hop{i}")))?;
    }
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
    let plain = json!({"worktree":root,"relativePath":"assets","limit":5000});
    let mut typed = plain.clone();
    typed["followSymlinks"] = true.into();
    let page = peer.call(METHOD, plain.clone()).await?;
    assert_eq!(
        entry(&page, "alias"),
        &json!({"name":"alias","isSymlink":true,"isDirectory":false})
    );
    let page = peer.call(METHOD, typed.clone()).await?;
    for name in ["alias", "chain", "absolute", "current", "hop1", "later"] {
        assert_eq!(
            entry(&page, name),
            &json!({"name":name,"isSymlink":true,"isDirectory":true})
        );
    }
    for name in [
        "file",
        "broken",
        "outside",
        "return",
        "nested",
        "cross",
        "subgit",
        "stage",
        "admin",
        "cycle-a",
        "cycle-b",
        "external-absolute",
        "hop0",
    ] {
        assert_eq!(
            entry(&page, name),
            &json!({"name":name,"isSymlink":true,"isDirectory":false})
        );
    }
    for (method, path) in [
        ("files.read", "assets/file"),
        ("files.stat", "assets/alias"),
        (METHOD, "assets/alias"),
        (METHOD, "assets/alias/deep"),
    ] {
        let result = peer
            .call(method, json!({"worktree":root,"relativePath":path}))
            .await?;
        assert!(result.get("error").is_some(), "{result}");
    }
    let mut first = typed.clone();
    first["limit"] = 1.into();
    assert_eq!(
        peer.call(METHOD, first.clone()).await?["result"]["hasMore"],
        true
    );
    first["followSymlinks"] = false.into();
    assert_eq!(peer.call(METHOD, first).await?["result"]["hasMore"], true);
    let cursor = json!({"name":"0","isDirectory":true});
    typed["after"] = cursor.clone();
    let mut next_plain = plain;
    next_plain["after"] = cursor;
    let next = peer.call(METHOD, next_plain).await?;
    assert_eq!(entry(&next, "absolute")["isDirectory"], false);
    fs::create_dir(tmp.path().join("outside"))?;
    fs::remove_file(listing.join("alias"))?;
    symlink("../../outside", listing.join("alias"))?;
    store.add_as(&root.join("new-workspace"), ProjectKind::Folder)?;
    let next = peer.call(METHOD, typed.clone()).await?;
    for name in ["alias", "chain", "later", "outside", "external-absolute"] {
        assert_eq!(entry(&next, name)["isDirectory"], false);
    }
    assert_eq!(entry(&next, "absolute")["isDirectory"], true);
    typed["followSymlinks"] = "true".into();
    assert_eq!(
        peer.call(METHOD, typed.clone()).await?["error"]["code"],
        "invalid_params"
    );
    typed["followSymlinks"] = true.into();
    assert_eq!(
        peer.call("files.read", typed.clone()).await?["error"]["code"],
        "invalid_params"
    );
    fs::rename(&root, tmp.path().join("old-work"))?;
    fs::create_dir_all(root.join("assets"))?;
    assert!(peer.call(METHOD, typed).await?.get("error").is_some());
    Ok(())
}
