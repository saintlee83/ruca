use super::{peer::Peer, *};
use ruca_transport::offer::ParsedOffer;
use serde_json::json;

fn host_command(home: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    c.env("HOME", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", home.join("gitconfig"));
    for key in [
        "GIT_AUTHOR_NAME",
        "GIT_AUTHOR_EMAIL",
        "GIT_COMMITTER_NAME",
        "GIT_COMMITTER_EMAIL",
        "EMAIL",
    ] {
        c.env_remove(key);
    }
    c
}
#[tokio::test]
async fn destination_creation_preserves_existing_folders_and_rejects_revoked_or_conflicting_targets()
-> Result<()> {
    let owner = tempdir()?;
    let root = tempdir()?;
    let dir = ruca_workspace::canonical_path(root.path())?;
    let home = owner.path();
    let store = Store::new(home.to_owned());
    let empty = dir.join("existing");
    fs::create_dir(&empty)?;
    let inode = same_file::Handle::from_path(&empty)?;
    fs::write(dir.join("occupied"), b"keep file")?;
    fs::create_dir(dir.join("content"))?;
    fs::write(dir.join("content/keep"), b"keep bytes")?;
    fs::write(home.join("gitconfig"), "[user]\n useConfigOnly = true\n")?;
    let mut command = host_command(home);
    for (kind, name) in [
        ("git", "fresh"),
        ("git", "existing"),
        ("folder", "notes"),
        ("git", "occupied"),
        ("folder", "content"),
        ("folder", "raced"),
    ] {
        command
            .args(["--allow-create-repo", kind])
            .arg(&dir)
            .arg(name);
    }
    let link = home.join("runtime");
    let mobile_link = home.join("mobile");
    let host = start_command(command, home, "127.0.0.1:0", &link, Some(&mobile_link), &[])?;
    let mut a = Peer::open(&link).await?;
    let mut b = Peer::open(&link).await?;
    let mut mobile = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(mobile_link)?, "mobile")?,
        false,
    )
    .await?;
    let rpc = "repo.create";
    let request = |n: &str, k: &str| json!({"parentPath":dir,"name":n,"kind":k});
    assert_eq!(
        mobile.call(rpc, request("fresh", "git")).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        a.call(rpc, request("outside", "folder")).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        a.call(rpc, request("fresh", "folder")).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        a.call(rpc, request("../fresh", "git")).await?["result"]["errorCode"],
        "nameInvalid"
    );
    assert_eq!(
        a.call(rpc, request("occupied", "git")).await?["result"]["errorCode"],
        "targetNotFolder"
    );
    assert_eq!(
        a.call(rpc, request("content", "folder")).await?["result"]["errorCode"],
        "targetNotEmpty"
    );
    let failure = a.call(rpc, request("fresh", "git")).await?;
    assert_eq!(
        failure["result"]["errorCode"], "gitIdentityMissing",
        "{failure}"
    );
    assert!(!dir.join("fresh").exists());
    fs::write(
        home.join("gitconfig"),
        "[user]\n name = Fixture\n email = fixture@example.invalid\n",
    )?;
    let req = request("fresh", "git");
    let (first, replay) = tokio::try_join!(a.call(rpc, req.clone()), b.call(rpc, req.clone()))?;
    assert_eq!(first["result"]["repo"]["kind"], "git", "{first}");
    assert_eq!(first["result"], replay["result"]);
    let commit = Command::new("git")
        .arg("-C")
        .arg(dir.join("fresh"))
        .args(["log", "-1", "--format=%s"])
        .output()?;
    assert!(commit.status.success());
    assert_eq!(String::from_utf8(commit.stdout)?.trim(), "Initial commit");
    let git = a.call(rpc, request("existing", "git")).await?;
    assert_eq!(git["result"]["repo"]["kind"], "git", "{git}");
    assert_eq!(inode, same_file::Handle::from_path(&empty)?);
    assert!(empty.join(".git").is_dir());
    let folder = a.call(rpc, request("notes", "folder")).await?;
    assert_eq!(folder["result"]["repo"]["kind"], "folder", "{folder}");
    assert_eq!(fs::read_dir(dir.join("notes"))?.count(), 0);
    assert_eq!(fs::read(dir.join("occupied"))?, b"keep file");
    assert_eq!(fs::read(dir.join("content/keep"))?, b"keep bytes");
    fs::create_dir(dir.join("raced"))?;
    fs::write(dir.join("raced/local"), b"other creator")?;
    assert_eq!(
        a.call(rpc, request("raced", "folder")).await?["result"]["errorCode"],
        "targetNotEmpty"
    );
    assert_eq!(fs::read(dir.join("raced/local"))?, b"other creator");
    assert_eq!(store.list()?.len(), 3);
    fs::remove_file(dir.join("content/keep"))?;
    assert_eq!(
        a.call(rpc, request("content", "folder")).await?["result"]["repo"]["kind"],
        "folder"
    );

    let mut again = Peer::open(&link).await?;
    assert_eq!(
        again.call(rpc, req.clone()).await?["result"],
        first["result"]
    );
    store.remove(&dir.join("fresh"))?;
    store.add_as(&dir.join("fresh"), ProjectKind::Git)?;
    assert_eq!(
        again.call(rpc, req.clone()).await?["error"]["code"],
        "permission_denied"
    );
    drop(host);
    let new_link = home.join("after-restart");
    let mut command = host_command(home);
    command
        .args(["--allow-create-repo", "git"])
        .arg(&dir)
        .arg("existing");
    let _host = start_command(command, home, "127.0.0.1:0", &new_link, None, &[])?;
    assert_eq!(
        Peer::open(&new_link)
            .await?
            .call(rpc, request("existing", "git"))
            .await?["result"],
        git["result"]
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn file_arrives_while_preparing_git_for_an_existing_empty_folder() -> Result<()> {
    use std::os::unix::{fs::MetadataExt, fs::PermissionsExt};
    let owner = tempdir()?;
    let temp = tempdir()?;
    let parent = temp.path().canonicalize()?;
    let home = owner.path().canonicalize()?;
    let dir = parent.join("approved");
    fs::create_dir(&dir)?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o710))?;
    let original = fs::metadata(&dir)?;
    let prepare = home.join("git");
    fs::write(
        &prepare,
        "#!/bin/sh\ncase \" $* \" in *' init '*) : > \"$QA_GATE/ready\"; i=0; while [ ! -e \"$QA_GATE/go\" ] && [ $i -lt 200 ]; do sleep .01; i=$((i+1)); done;; esac\nexec /usr/bin/git \"$@\"\n",
    )?;
    fs::set_permissions(&prepare, fs::Permissions::from_mode(0o700))?;
    fs::write(
        home.join("gitconfig"),
        "[user]\n name = Test\n email = test@example.invalid\n",
    )?;
    let mut cmd = host_command(&home);
    cmd.env("QA_GATE", &home)
        .env(
            "PATH",
            std::env::join_paths([home.as_path(), Path::new("/usr/bin"), Path::new("/bin")])?,
        )
        .args(["--allow-create-repo", "git"])
        .arg(&parent)
        .arg("approved");
    let link = home.join("access");
    let _host = start_command(cmd, &home, "127.0.0.1:0", &link, None, &[])?;
    let mut peer = Peer::open(&link).await?;
    let (reply, ()) = tokio::try_join!(
        peer.call(
            "repo.create",
            json!({"parentPath":parent,"name":"approved"})
        ),
        async {
            let until = Instant::now() + Duration::from_secs(3);
            while !home.join("ready").exists() {
                anyhow::ensure!(Instant::now() < until, "Git was not invoked");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            fs::write(dir.join("created-by-owner"), b"preserved")?;
            fs::write(home.join("go"), b"go")?;
            Ok(())
        }
    )?;
    assert_eq!(reply["result"]["errorCode"], "targetNotEmpty", "{reply}");
    assert_eq!(fs::read(dir.join("created-by-owner"))?, b"preserved");
    assert!(!dir.join(".git").exists());
    assert_eq!(fs::metadata(&dir)?.ino(), original.ino());
    assert_eq!(fs::metadata(&dir)?.mode(), original.mode());
    assert!(Store::new(home.clone()).list()?.is_empty());

    // Fail the catalog rename after .git is published. This operation owns only the fixture's path.
    for file in [
        dir.join("created-by-owner"),
        home.join("ready"),
        home.join("go"),
    ] {
        fs::remove_file(file)?;
    }
    let request = json!({"parentPath":parent,"name":"approved"});
    let catalog = home.join("projects.json");
    let backup = home.join("catalog-before-fixture");
    let (failed, ()) = tokio::try_join!(peer.call("repo.create", request.clone()), async {
        let until = Instant::now() + Duration::from_secs(3);
        while !home.join("ready").exists() {
            anyhow::ensure!(
                Instant::now() < until,
                "Git was not preparing the second request"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        if catalog.exists() {
            fs::rename(&catalog, &backup)?;
        }
        fs::create_dir(&catalog)?;
        fs::write(home.join("go"), b"go")?;
        Ok(())
    })?;
    assert_eq!(
        failed["result"]["errorCode"], "prepareDirectoryFailed",
        "{failed}"
    );
    assert!(
        failed["result"]["error"]
            .as_str()
            .unwrap()
            .contains("preserved")
    );
    assert!(dir.join(".git/HEAD").is_file());
    let admin = same_file::Handle::from_path(dir.join(".git"))?;
    fs::remove_dir(&catalog)?;
    if backup.exists() {
        fs::rename(backup, &catalog)?;
    }
    let mut reconnect = Peer::open(&link).await?;
    assert_eq!(
        reconnect.call("repo.create", request).await?["result"]["repo"]["kind"],
        "git"
    );
    assert_eq!(admin, same_file::Handle::from_path(dir.join(".git"))?);
    assert_eq!(Store::new(home).list()?.len(), 1);

    Ok(())
}
