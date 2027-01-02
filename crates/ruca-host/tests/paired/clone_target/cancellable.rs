//! Use only local Git fixtures and an isolated host. A marker, not a timer,
//! determines when the simulated network transfer can be stopped.
use super::*;
use ruca_remote::{
    repo_clone::{self, Options, Outcome},
    terminal_follow::Route,
};
use std::path::PathBuf;
use uuid::Uuid;

const CLONE: &str = "repo.cloneCancellable";
const CANCEL: &str = "repo.cloneCancel";

struct Fixture {
    _dir: tempfile::TempDir,
    profile: PathBuf,
    source: PathBuf,
    parent: PathBuf,
    link: PathBuf,
}

impl Fixture {
    fn new() -> Result<Self> {
        let dir = tempdir()?;
        let root = ruca_workspace::canonical_path(dir.path())?;
        let profile = root.join("host");
        let parent = root.join("projects");
        let source = root.join("source");
        for path in [&profile, &parent, &source] {
            fs::create_dir(path)?;
        }
        fs::write(source.join("file"), "original")?;
        for args in [
            vec!["init", "-q", "--template=", "-b", "main"],
            vec!["add", "file"],
            vec!["commit", "-qm", "initial"],
        ] {
            let status = Command::new("git")
                .current_dir(&source)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", root.join("empty"))
                .env_remove("GIT_CONFIG_PARAMETERS")
                .env_remove("GIT_CONFIG_COUNT")
                .args([
                    "-c",
                    "user.name=fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "-c",
                    "commit.gpgSign=false",
                ])
                .args(args)
                .status()?;
            anyhow::ensure!(status.success(), "Local repository fixture");
        }
        Ok(Self {
            link: profile.join("runtime"),
            profile,
            parent,
            source,
            _dir: dir,
        })
    }
    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        command
            .arg("--allow-clone-repo")
            .arg(&self.source)
            .arg(&self.parent)
            .arg("tools")
            .env("HOME", &self.profile)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.profile.join("empty"));
        command
    }
    fn start(&self, command: Command) -> Result<Host> {
        start_command(
            command,
            &self.profile,
            "127.0.0.1:0",
            &self.link,
            Some(&self.profile.join("mobile")),
            &[],
        )
    }
    fn params(&self, operation: Uuid) -> Value {
        json!({"operationId":operation,"url":self.source,"destination":self.parent,"folderName":"tools"})
    }
    fn options(&self, operation: Uuid) -> Options {
        Options {
            url: self.source.to_str().unwrap().to_owned(),
            destination: self.parent.to_str().unwrap().to_owned(),
            folder_name: Some("tools".to_owned()),
            operation_id: Some(operation),
        }
    }
    fn staging(&self) -> Result<Vec<PathBuf>> {
        Ok(fs::read_dir(&self.profile)?
            .collect::<std::io::Result<Vec<_>>>()?
            .into_iter()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".ruca-project-")
            })
            .map(|entry| entry.path())
            .collect())
    }
}

#[tokio::test]
async fn only_the_approved_checkout_can_finish_and_late_cancellation_keeps_edits() -> Result<()> {
    let f = Fixture::new()?;
    let _host = f.start(f.command())?;
    let id = Uuid::new_v4();
    let args = f.params(id);
    let stop = json!({"operationId":id});
    let mut a = Peer::open(&f.link).await?;
    let mut b = Peer::open(&f.link).await?;
    let mut mobile = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(f.profile.join("mobile"))?, "mobile")?,
        false,
    )
    .await?;
    for (method, p) in [(CLONE, args.clone()), (CANCEL, stop.clone())] {
        assert_eq!(
            mobile.call(method, p).await?["error"]["code"],
            "permission_denied"
        );
    }
    for (key, bad) in [
        ("url", json!("https://example.invalid/another")),
        ("destination", json!(f.source)),
        ("folderName", json!("other")),
        ("operationId", json!(Uuid::nil())),
        ("password", json!("secret")),
        ("overwrite", json!(true)),
    ] {
        let mut changed = args.clone();
        changed[key] = bad;
        assert_eq!(a.call(CLONE, changed).await?["ok"], false);
    }
    assert_eq!(
        a.call(CANCEL, json!({"operationId":id,"destination":f.parent}))
            .await?["error"]["code"],
        "invalid_params"
    );
    assert_eq!(
        a.call("repo.clone", args.clone()).await?["error"]["code"],
        "invalid_params"
    );
    assert!(!f.parent.join("tools").exists());
    let success = a.call(CLONE, args.clone()).await?;
    assert_eq!(success["ok"], true, "{success}");
    let file = f.parent.join("tools/file");
    assert_eq!(fs::read_to_string(&file)?, "original");
    fs::write(&file, "user edit")?;
    assert_eq!(
        a.call(CANCEL, stop.clone()).await?["result"],
        json!({"cancelled":false,"outcome":"finished"})
    );
    assert_eq!(
        b.call(CANCEL, stop).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        a.call(CLONE, args).await?["error"]["code"],
        "clone_operation_used"
    );
    let receipt = repo_clone::run(
        Offer::read_file(&f.link)?,
        Route::Direct,
        f.options(id),
        std::future::pending(),
    )
    .await?;
    assert_eq!(
        receipt,
        Outcome::Cloned {
            repo_id: success["result"]["repo"]["id"].as_str().unwrap().to_owned()
        }
    );
    assert_eq!(fs::read_to_string(file)?, "user edit");
    assert_eq!(Store::new(f.profile.clone()).list()?.len(), 1);
    assert!(f.staging()?.is_empty());
    Ok(())
}

#[cfg(unix)]
impl Fixture {
    fn stalled(&self) -> Result<Host> {
        use std::os::unix::fs::PermissionsExt;
        let tools = self.profile.join("bin");
        fs::create_dir(&tools)?;
        let script = tools.join("git");
        let path = ruca_workspace::diagnostics::search_path()?;
        let git = ruca_workspace::diagnostics::locate("git", &path).unwrap();
        fs::write(tools.join("real"), git.to_str().unwrap())?;
        fs::write(
            &script,
            r#"#!/bin/sh
set -eu
bin=$(dirname "$0")
case " $* " in
  *" config --no-includes --file - "*)
    if test -f "$bin/fail-after-publish"; then
      destination=$(cat "$bin/destination")
      if test -d "$destination/.git"; then
        printf 'independent' > "$destination/added-during-registration"
        if test "$(cat "$bin/fail-after-publish")" = verify; then
          exit 1
        fi
        # Prevent the final atomic catalog replacement, even as root.
        catalog="$bin/../projects.json"
        if test -f "$catalog"; then mv "$catalog" "$bin/saved-catalog"; fi
        mkdir "$catalog"
      fi
    fi
    if test -f "$bin/notify-config"; then
      "$(cat "$bin/real")" "$@"
      printf verified > "$bin/started"
      exit 0
    fi
    ;;
  *" clone "*)
    echo started >> "$bin/transfers"
    if ! test -f "$bin/retry"; then
      printf partial > project/partial
      if test -f "$bin/with-helper"; then
        sleep 80 &
        helper=$!
        trap 'wait "$helper" || true; exit 1' TERM
        printf '%s' "$helper" > "$bin/helper"
        printf '%s' "$$" > "$bin/started"
        wait "$helper"
        exit 1
      fi
      printf '%s' "$$" > "$bin/started"
      exec sleep 80
    fi
    ;;
esac
exec "$(cat "$bin/real")" "$@"
"#,
        )?;
        fs::set_permissions(script, fs::Permissions::from_mode(0o700))?;
        let mut command = self.command();
        command.env(
            "PATH",
            std::env::join_paths(std::iter::once(tools).chain(std::env::split_paths(&path)))?,
        );
        self.start(command)
    }

    async fn started(&self) -> Result<()> {
        let until = Instant::now() + Duration::from_secs(30);
        while fs::read_to_string(self.profile.join("bin/started"))
            .ok()
            .is_none_or(|s| s.is_empty())
        {
            anyhow::ensure!(Instant::now() < until, "The clone never started");
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        Ok(())
    }
}

#[cfg(unix)]
async fn after_publication(fault: &str, cancellable: bool) -> Result<()> {
    let f = Fixture::new()?;
    let _host = f.stalled()?;
    let tools = f.profile.join("bin");
    let destination = f.parent.join("tools");
    fs::write(tools.join("retry"), "")?;
    fs::write(tools.join("destination"), destination.to_str().unwrap())?;
    fs::write(tools.join("fail-after-publish"), fault)?;
    let id = Uuid::new_v4();
    let mut peer = Peer::open(&f.link).await?;
    let mut params = f.params(id);
    let method = if cancellable {
        CLONE
    } else {
        params.as_object_mut().unwrap().remove("operationId");
        "repo.clone"
    };
    let reply = peer.call(method, params).await?;
    assert_eq!(reply["ok"], false, "{reply}");
    assert!(reply.get("result").is_none(), "{reply}");
    if cancellable {
        assert_eq!(reply["error"]["code"], "clone_unconfirmed");
        let late = peer.call(CANCEL, json!({"operationId":id})).await?;
        assert_eq!(
            late["result"],
            json!({"cancelled":false,"outcome":"unconfirmed"})
        );
    } else {
        assert_eq!(reply["error"]["code"], "permission_denied");
    }
    fs::remove_file(tools.join("fail-after-publish"))?;
    if fault == "catalog" {
        let catalog = f.profile.join("projects.json");
        fs::remove_dir(&catalog)?;
        let saved = tools.join("saved-catalog");
        if saved.exists() {
            fs::rename(saved, catalog)?;
        }
    }
    let store = Store::new(f.profile.clone());
    assert!(store.list()?.is_empty());
    assert!(f.staging()?.is_empty());
    let original = destination.join("file");
    let added = destination.join("added-during-registration");
    assert_eq!(fs::read_to_string(&original)?, "original");
    assert_eq!(fs::read_to_string(&added)?, "independent");
    fs::write(&original, "local changes")?;
    fs::write(destination.join("later"), "new file")?;

    // Even another valid clone of the very same source is a different
    // directory. The first pin must survive this failed lookup too.
    let away = f.parent.join("held");
    fs::rename(&destination, &away)?;
    let replaced = Command::new("git")
        .current_dir(&f.parent)
        .env("HOME", &f.profile)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", f.profile.join("empty"))
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_CONFIG_COUNT")
        .env_remove("GIT_CONFIG_PARAMETERS")
        .args(["clone", "--no-local", "--template=", "--quiet", "--"])
        .arg(&f.source)
        .arg(&destination)
        .status()?;
    assert!(replaced.success());
    fs::write(destination.join("separate-work"), "other checkout")?;
    let denied = peer.call(CLONE, f.params(Uuid::new_v4())).await?;
    assert_eq!(denied["error"]["code"], "permission_denied", "{denied}");
    assert!(store.list()?.is_empty());
    assert_eq!(fs::read_to_string(&original)?, "original");
    fs::rename(&destination, f.parent.join("replacement"))?;
    fs::rename(&away, &destination)?;

    let retry = repo_clone::run(
        Offer::read_file(&f.link)?,
        Route::Direct,
        f.options(Uuid::new_v4()),
        std::future::pending(),
    )
    .await?;
    assert!(matches!(retry, Outcome::Cloned { .. }));
    assert_eq!(store.list()?.len(), 1);
    assert_eq!(fs::read_to_string(&original)?, "local changes");
    assert_eq!(fs::read_to_string(added)?, "independent");
    assert_eq!(fs::read_to_string(destination.join("later"))?, "new file");
    assert_eq!(
        fs::read_to_string(f.parent.join("replacement/separate-work"))?,
        "other checkout"
    );
    assert_eq!(fs::read_to_string(tools.join("transfers"))?, "started\n");
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn post_publication_verification_failure_keeps_the_checkout_pinned() -> Result<()> {
    after_publication("verify", true).await?;
    // The original single-call CLI still receives the original fault.
    after_publication("verify", false).await
}

#[cfg(unix)]
#[tokio::test]
async fn post_publication_catalog_failure_preserves_edits_for_a_registration_retry() -> Result<()> {
    after_publication("catalog", true).await
}

#[tokio::test]
async fn preflight_permission_does_not_authorize_a_clone_or_its_cancellation() -> Result<()> {
    let f = Fixture::new()?;
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.arg("--share-clone-parent").arg(&f.parent);
    let _host = f.start(cmd)?;
    let mut peer = Peer::open(&f.link).await?;
    let id = Uuid::new_v4();
    for (method, params) in [(CLONE, f.params(id)), (CANCEL, json!({"operationId":id}))] {
        assert_eq!(
            peer.call(method, params).await?["error"]["code"],
            "permission_denied"
        );
    }
    let reply = repo_clone::run(
        Offer::read_file(&f.link)?,
        Route::Direct,
        f.options(id),
        std::future::pending(),
    )
    .await;
    assert!(reply.is_err());
    assert!(f.staging()?.is_empty() && !f.parent.join("tools").exists());
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn changing_only_the_verified_config_while_publication_is_blocked_preserves_the_stage()
-> Result<()> {
    let f = Fixture::new()?;
    let _host = f.stalled()?;
    fs::write(f.profile.join("bin/retry"), "")?;
    fs::write(f.profile.join("bin/notify-config"), "")?;
    let mut peer = Peer::open(&f.link).await?;
    let gate = fs::File::options()
        .read(true)
        .write(true)
        .open(f.profile.join("projects.lock"))?;
    gate.lock()?;
    peer.send("start", CLONE, f.params(Uuid::new_v4())).await?;
    // The same Git binary has parsed the original config. Keep publication
    // blocked until an independent change to that exact file is complete.
    f.started().await?;
    let scratch = f.staging()?.pop().unwrap();
    let config = scratch.join("project/.git/config");
    let changed = "[remote \"origin\"]\nurl = /independent\n";
    fs::write(&config, changed)?;
    gate.unlock()?;
    let reply = peer.recv().await?;
    assert_eq!(reply["error"]["code"], "clone_unconfirmed", "{reply}");
    assert_eq!(fs::read_to_string(config)?, changed);
    assert!(!f.parent.join("tools").exists());
    assert!(Store::new(f.profile.clone()).list()?.is_empty());
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn a_replaced_stage_is_preserved_and_blocks_retries_from_any_connection() -> Result<()> {
    let f = Fixture::new()?;
    let _host = f.stalled()?;
    let id = Uuid::new_v4();
    let mut peer = Peer::open(&f.link).await?;
    peer.send("start", CLONE, f.params(id)).await?;
    f.started().await?;
    let scratch = f.staging()?.pop().unwrap();
    fs::rename(scratch.join("project"), scratch.join("original"))?;
    fs::create_dir(scratch.join("project"))?;
    fs::write(scratch.join("project/keep"), "independent")?;
    let stop = json!({"operationId":id});
    peer.send("stop", CANCEL, stop.clone()).await?;
    assert_eq!(peer.recv().await?["error"]["code"], "clone_unconfirmed");
    let unknown = json!({"outcome":"unconfirmed","cancelled":false});
    assert_eq!(peer.recv().await?["result"], unknown);
    assert_eq!(peer.call(CANCEL, stop).await?["result"], unknown);
    let mut retry = Peer::open(&f.link).await?;
    let mut args = f.params(Uuid::new_v4());
    assert_eq!(
        retry.call(CLONE, args.clone()).await?["error"]["code"],
        "clone_unconfirmed"
    );
    args.as_object_mut().unwrap().remove("operationId");
    assert_eq!(
        retry.call("repo.clone", args).await?["error"]["code"],
        "clone_unconfirmed"
    );
    assert_eq!(
        fs::read_to_string(scratch.join("project/keep"))?,
        "independent"
    );
    assert_eq!(
        fs::read_to_string(scratch.join("original/partial"))?,
        "partial"
    );
    assert!(!f.parent.join("tools").exists());
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn stop_is_socket_owned_and_preserves_an_independent_directory() -> Result<()> {
    let f = Fixture::new()?;
    let _host = f.stalled()?;
    fs::write(f.profile.join("bin/with-helper"), "")?;
    let operation = Uuid::new_v4();
    let mut a = Peer::open(&f.link).await?;
    let mut b = Peer::open(&f.link).await?;
    a.send("start", CLONE, f.params(operation)).await?;
    f.started().await?;
    let pid = fs::read_to_string(f.profile.join("bin/started"))?;
    let stop = json!({"operationId":operation});
    assert_eq!(
        b.call(CANCEL, stop.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        b.call(CLONE, f.params(operation)).await?["error"]["code"],
        "clone_busy"
    );
    assert_eq!(
        a.call(CANCEL, json!({"operationId":Uuid::new_v4()}))
            .await?["error"]["code"],
        "permission_denied"
    );
    let occupied = f.parent.join("tools");
    fs::create_dir(&occupied)?;
    fs::write(occupied.join("keep"), "independent")?;
    a.send("stop", CANCEL, stop).await?;
    let clone = a.recv().await?;
    let cancellation = a.recv().await?;
    assert_eq!(clone["id"], "start");
    assert_eq!(clone["result"], json!({"cancelled":true}));
    assert_eq!(cancellation["id"], "stop");
    assert_eq!(
        cancellation["result"],
        json!({"cancelled":true,"outcome":"cancelled"})
    );
    let process = rustix::process::Pid::from_raw(pid.parse()?).unwrap();
    let helper = fs::read_to_string(f.profile.join("bin/helper"))?;
    let helper = rustix::process::Pid::from_raw(helper.parse()?).unwrap();
    assert_eq!(
        rustix::process::test_kill_process(helper),
        Err(rustix::io::Errno::SRCH)
    );
    assert_eq!(
        rustix::process::test_kill_process_group(process),
        Err(rustix::io::Errno::SRCH)
    );
    assert!(f.staging()?.is_empty());
    assert_eq!(
        a.call(CLONE, f.params(Uuid::new_v4())).await?["error"]["code"],
        "clone_target_taken"
    );
    assert_eq!(fs::read_to_string(occupied.join("keep"))?, "independent");
    assert!(Store::new(f.profile.clone()).list()?.is_empty());
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn disconnect_and_explicit_cancellation_stop_git_before_a_fresh_retry() -> Result<()> {
    let f = Fixture::new()?;
    let _host = f.stalled()?;
    let mut peer = Peer::open(&f.link).await?;
    peer.send("clone", CLONE, f.params(Uuid::new_v4())).await?;
    f.started().await?;
    drop(peer);
    let until = Instant::now() + Duration::from_secs(30);
    while !f.staging()?.is_empty() {
        anyhow::ensure!(
            Instant::now() < until,
            "Disconnect did not stop the transfer"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    fs::remove_file(f.profile.join("bin/started"))?;
    let cancel = async { f.started().await.unwrap() };
    let outcome = repo_clone::run(
        Offer::read_file(&f.link)?,
        Route::Direct,
        f.options(Uuid::new_v4()),
        cancel,
    )
    .await?;
    assert_eq!(outcome, Outcome::Cancelled);
    assert!(!f.parent.join("tools").exists());
    assert!(f.staging()?.is_empty());
    fs::write(f.profile.join("bin/retry"), "")?;
    let retry = repo_clone::run(
        Offer::read_file(&f.link)?,
        Route::Direct,
        f.options(Uuid::new_v4()),
        std::future::pending(),
    )
    .await?;
    assert!(matches!(retry, Outcome::Cloned { .. }));
    assert_eq!(fs::read_to_string(f.parent.join("tools/file"))?, "original");
    assert_eq!(Store::new(f.profile.clone()).list()?.len(), 1);
    Ok(())
}
