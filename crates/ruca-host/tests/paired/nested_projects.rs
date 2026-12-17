use super::{peer::Peer, *};
use ruca_transport::offer::ParsedOffer;
use serde_json::json;

fn init(path: &Path) -> Result<()> {
    fs::create_dir_all(path)?;
    anyhow::ensure!(
        Command::new("git")
            .args(["init", "-q"])
            .arg(path)
            .status()?
            .success(),
        "git init"
    );
    Ok(())
}

#[tokio::test]
async fn nested_project_scan_and_import_use_distinct_live_roots_and_per_row_results() -> Result<()>
{
    let profile = tempdir()?;
    let work = tempdir()?;
    let base = ruca_workspace::canonical_path(work.path())?;
    let root = base.join("group");
    let read = base.join("read");
    let outside = base.join("outside");
    let team = root.join("team");
    let one = team.join("one");
    let two = team.join("둘");
    let bad = root.join("malformed");
    let private = root.join(".ssh/private");
    let ignored = root.join("ignored/repo");
    let child = one.join("inside/child");
    let excluded = root.join("container/vendor/example");
    for p in [
        &one,
        &two,
        &outside,
        &child,
        &ignored,
        &excluded,
        &private,
        &read.join("readonly"),
    ] {
        init(p)?;
    }
    fs::create_dir_all(bad.join(".git"))?;
    fs::write(root.join(".gitignore"), "ignored/\n")?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, root.join("linked"))?;
    let runtime = profile.path().join("runtime");
    let mobile = profile.path().join("mobile");
    let _host = start(
        profile.path(),
        "127.0.0.1:0",
        &runtime,
        Some(&mobile),
        false,
        &[
            ("--scan-project-root", &read),
            ("--import-project-root", &root),
        ],
    )?;
    let mut peer = Peer::open(&runtime).await?;
    let scan = "projectGroup.scanNested";
    let import = "projectGroup.importNested";
    let response = peer.call(scan, json!({"path":root})).await?;
    let data = &response["result"];
    assert_eq!(data["selectedPathKind"], "non_git_folder", "{response}");
    assert_eq!(data["timeoutMs"], 15000);
    assert_eq!(data["maxDepth"], 3);
    assert_eq!(data["maxRepos"], 100);
    assert_eq!(data["truncated"], false);
    assert_eq!(data["stopped"], false);
    assert_eq!(data["timedOut"], false);
    let entries = data["repos"].as_array().unwrap();
    assert_eq!(entries.len(), 3, "{data}");
    assert!(entries.contains(&json!({"path":two,"displayName":"둘","depth":2})));
    assert_eq!(
        peer.call(scan, json!({"path":read})).await?["result"]["repos"][0]["displayName"],
        "readonly"
    );
    assert_eq!(
        peer.call(scan, json!({"path":one})).await?["error"]["code"],
        "permission_denied"
    );
    let args = json!({"parentPath":root,"groupName":"Selected","projectPaths":[one,two,one,bad,outside],"mode":"group"});
    let mut denied = args.clone();
    denied["parentPath"] = json!(read);
    assert_eq!(
        peer.call(import, denied).await?["error"]["code"],
        "permission_denied"
    );
    let mut mobile = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert_eq!(
        mobile.call(scan, json!({"path":root})).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        mobile.call(import, args.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let empty = peer
        .call(
            import,
            json!({"parentPath":root,"projectPaths":[],"mode":"group"}),
        )
        .await?;
    assert_eq!(
        empty["result"],
        json!({"projects":[],"importedCount":0,"alreadyKnownCount":0,"failedCount":0})
    );
    let first = peer.call(import, args.clone()).await?;
    let out = &first["result"];
    assert_eq!(out["importedCount"], 2, "{first}");
    assert_eq!(out["failedCount"], 2);
    assert_eq!(out["projects"][0]["errorCode"], "not_in_scan");
    assert_eq!(out["projects"][3]["errorCode"], "not_git_repository");
    assert_eq!(out["group"]["name"], "Selected");
    assert!(out["group"].get("projects").is_none());
    let second = peer.call(import, args.clone()).await?;
    assert_eq!(second["result"]["alreadyKnownCount"], 2);
    assert_eq!(second["result"]["importedCount"], 0);
    assert_eq!(second["result"]["group"]["id"], out["group"]["id"]);
    let store = Store::new(profile.path().to_owned());
    assert_eq!(store.list()?.len(), 2);
    let groups = store.groups()?;
    assert_eq!(groups.len(), 2);
    assert!(groups.iter().any(|g| g.name == "team"
        && g.projects.len() == 2
        && g.parent_group_id.as_ref() == out["group"]["id"].as_str().map(str::to_string).as_ref()));
    #[cfg(unix)]
    {
        fs::rename(&root, base.join("moved"))?;
        fs::create_dir(&root)?;
        init(&root.join("new"))?;
        assert_eq!(
            peer.call(scan, json!({"path":root})).await?["error"]["code"],
            "permission_denied"
        );
        assert_eq!(
            peer.call(import, args).await?["error"]["code"],
            "permission_denied"
        );
        assert_eq!(store.list()?.len(), 2);
    }
    Ok(())
}

#[tokio::test]
async fn nested_project_linked_checkouts_must_prove_their_primary_and_back_pointer_inside_the_grant()
-> Result<()> {
    let home = tempdir()?;
    let temp = tempdir()?;
    let base = ruca_workspace::canonical_path(temp.path())?;
    let root = base.join("scope");
    let main = root.join("primary");
    let outside = base.join("foreign");
    let team = root.join("team");
    let linked = team.join("link");
    let external = team.join("external");
    let ignored = root.join("not-selected");
    let ignored_link = team.join("ignored-primary");
    for p in [&main, &outside, &ignored] {
        init(p)?;
        anyhow::ensure!(
            Command::new("git")
                .arg("-C")
                .arg(p)
                .args([
                    "-c",
                    "user.name=Ruca QA",
                    "-c",
                    "user.email=fixture@invalid",
                    "-c",
                    "commit.gpgsign=false",
                    "commit",
                    "-qm",
                    "first",
                    "--allow-empty"
                ])
                .status()?
                .success(),
            "fixture commit"
        );
    }
    fs::create_dir_all(team)?;
    fs::write(root.join(".gitignore"), "not-selected/\n")?;
    for (p, link) in [
        (&main, &linked),
        (&outside, &external),
        (&ignored, &ignored_link),
    ] {
        anyhow::ensure!(
            Command::new("git")
                .arg("-C")
                .arg(p)
                .args(["worktree", "add", "--quiet", "--detach"])
                .arg(link)
                .status()?
                .success(),
            "fixture linked checkout"
        );
    }
    let offer = home.path().join("runtime");
    let _host = start(
        home.path(),
        "127.0.0.1:0",
        &offer,
        None,
        false,
        &[("--import-project-root", &root)],
    )?;
    let mut peer = Peer::open(&offer).await?;
    let method = "projectGroup.importNested";
    let args = json!({"parentPath":root,"groupName":"","projectPaths":[linked,main,external,ignored_link],"mode":"separate"});
    let response = peer.call(method, args).await?;
    let r = &response["result"];
    assert_eq!(r["importedCount"], 1, "{response}");
    assert_eq!(r["alreadyKnownCount"], 1);
    assert_eq!(r["failedCount"], 2);
    assert_eq!(r["projects"][3]["errorCode"], "not_git_repository");
    assert_eq!(r["projects"][2]["errorCode"], "not_git_repository");
    assert_eq!(r["projects"][0]["projectId"], r["projects"][1]["projectId"]);
    assert!(r.get("group").is_none());
    let store = Store::new(home.path().to_owned());
    assert_eq!(store.list()?.len(), 1);
    assert_eq!(store.list()?[0].path, main);
    let fake = root.join("bad-link");
    fs::create_dir(&fake)?;
    fs::copy(linked.join(".git"), fake.join(".git"))?;
    let result=peer.call(method,json!({"parentPath":root,"groupName":"Should not exist","projectPaths":[fake],"mode":"group"})).await?;
    assert_eq!(result["result"]["failedCount"], 1);
    assert!(store.groups()?.is_empty());
    Ok(())
}
