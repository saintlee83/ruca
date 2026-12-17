use super::{peer::Peer, *};
use ruca_transport::offer::ParsedOffer;
use serde_json::json;

#[tokio::test]
async fn exact_destination_registration_retries_identity_and_legacy_refusal() -> Result<()> {
    let owner = tempdir()?;
    let files = tempdir()?;
    let paths = ruca_workspace::canonical_path(files.path())?;
    let repo = paths.join("repo");
    let folder = paths.join("folder");
    let other = paths.join("other");
    for p in [&repo, &folder, &other] {
        fs::create_dir(p)?;
    }
    assert!(
        Command::new("git")
            .arg("init")
            .arg("-q")
            .arg(&repo)
            .status()?
            .success()
    );
    let link = owner.path().join("runtime");
    let mobile = owner.path().join("mobile");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.args(["--allow-add-repo", "git"])
        .arg(&repo)
        .args(["--allow-add-repo", "folder"])
        .arg(&folder);
    let _host = start_command(cmd, owner.path(), "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let mut peer = Peer::open(&link).await?;
    let mut second = Peer::open(&link).await?;
    let mut mobile = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let git = json!({"path":repo, "displayName":" Tools "});
    assert_eq!(
        mobile.call("repo.add", git.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let legacy = json!({"connectionId":"ssh:private","remotePath":folder,"kind":"folder"});
    assert_eq!(
        peer.call("repo.addRemote", legacy.clone()).await?["error"]["code"],
        "runtime_error"
    );
    assert_eq!(
        mobile.call("repo.addRemote", legacy).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call("repo.add", json!({"path":other,"kind":"folder"}))
            .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call("repo.add", json!({"path":repo,"connectionId":"ssh:wrong"}))
            .await?["error"]["code"],
        "invalid_params"
    );
    assert_eq!(
        peer.call("repo.add", json!({"path":folder})).await?["error"]["code"],
        "permission_denied"
    );
    let store = Store::new(owner.path().to_owned());
    assert!(store.list()?.is_empty());
    let (a, b) = tokio::try_join!(
        peer.call("repo.add", git.clone()),
        second.call("repo.add", git.clone())
    )?;
    assert_eq!(a["result"]["repo"]["displayName"], "Tools", "{a}");
    assert_eq!(a["result"], b["result"]);
    let replay = second
        .call("repo.add", json!({"path":repo,"displayName":"Overwrite"}))
        .await?;
    assert_eq!(replay["result"], a["result"]);
    let plain = json!({"path":folder,"kind":"folder","displayName":"Notes"});
    assert_eq!(
        peer.call("repo.add", plain.clone()).await?["result"]["repo"]["kind"],
        "folder"
    );
    assert_eq!(store.list()?.len(), 2);
    #[cfg(unix)]
    {
        fs::rename(repo.join(".git"), paths.join("original-git"))?;
        assert!(
            Command::new("git")
                .arg("init")
                .arg("-q")
                .arg(&repo)
                .status()?
                .success()
        );
        assert_eq!(
            second.call("repo.add", git.clone()).await?["error"]["code"],
            "permission_denied"
        );
        fs::rename(repo.join(".git"), paths.join("other-git"))?;
        fs::rename(paths.join("original-git"), repo.join(".git"))?;
    }
    store.remove(&repo)?;
    assert_eq!(
        peer.call("repo.add", git.clone()).await?["error"]["code"],
        "permission_denied"
    );
    store.add_as(&repo, ProjectKind::Git)?;
    assert_eq!(
        second.call("repo.add", git).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(store.get(&repo)?.name, "repo");
    #[cfg(unix)]
    {
        fs::rename(&folder, paths.join("relocated"))?;
        fs::create_dir(&folder)?;
        assert_eq!(
            peer.call("repo.add", plain.clone()).await?["error"]["code"],
            "permission_denied"
        );
        fs::remove_dir(&folder)?;
        std::os::unix::fs::symlink(paths.join("relocated"), &folder)?;
        assert_eq!(
            peer.call("repo.add", plain).await?["error"]["code"],
            "permission_denied"
        );
    }
    Ok(())
}
