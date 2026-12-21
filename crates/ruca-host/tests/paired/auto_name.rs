//! Real disposable linked checkouts and a loopback-only fake naming model.
use super::{peer::Peer, *};
use ruca_remote::{
    RuntimeRequest,
    auto_name::{Command as Action, Request},
};
use ruca_workspace::{
    Project, Workspace,
    auto_name::{State, Target},
    lineage::{Checkout, CreationSource},
};
use serde_json::json;
use std::{collections::BTreeSet, os::unix::fs::PermissionsExt, path::PathBuf};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

const READ: &str = "worktree.autoName.availability";
const RETRY: &str = "worktree.autoName.retry";
const DISMISS: &str = "worktree.autoName.dismiss";
const WAIT: &str = "worktree.autoName.wait";
const REVIEWED: &str = "Repair 검색 dialog";

fn git(path: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .current_dir(path)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args([
            "-c",
            "user.name=Ruca fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .output()?;
    anyhow::ensure!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim_end().into())
}

struct Fixture {
    _tmp: tempfile::TempDir,
    store: Store,
    project: Project,
    work: Workspace,
    id: String,
    old: String,
    listener: TcpListener,
}

impl Fixture {
    async fn new() -> Result<Self> {
        let tmp = tempdir()?;
        let profile = tmp.path().join("profile");
        let root = tmp.path().join("project");
        fs::create_dir(&root)?;
        fs::create_dir(&profile)?;
        fs::set_permissions(&profile, fs::Permissions::from_mode(0o700))?;
        git(&root, &["init", "-q", "-b", "main"])?;
        git(&root, &["config", "core.logAllRefUpdates", "true"])?;
        fs::write(root.join("file"), "base")?;
        git(&root, &["add", "file"])?;
        git(&root, &["commit", "-qm", "fixture"])?;
        let store = Store::new(profile);
        let project = store.add_as(&root, ProjectKind::Git)?;
        let work = store.create_named_automatically(&project, None, None, &BTreeSet::new())?;
        let pin = Checkout::read(&project.path, &work.path)?;
        store.record_workspace_creation(&project, &work, &pin, CreationSource::Cli)?;
        let old = work.branch.clone().unwrap();
        let id = format!("{}::{}", project.runtime_id(), work.path.display());
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        Ok(Self {
            _tmp: tmp,
            store,
            project,
            work,
            id,
            old,
            listener,
        })
    }

    fn serve(&self, name: &str, mobile: Option<&Path>) -> Result<(Host, PathBuf)> {
        let home = self.store.profile_dir();
        let link = home.join(name);
        let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        command
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("HOME", home)
            .arg("--allow-auto-name")
            .arg(&self.work.path)
            .arg(self.listener.local_addr()?.port().to_string())
            .arg("local:test")
            .arg(REVIEWED);
        Ok((
            start_command(command, home, "127.0.0.1:0", &link, mobile, &[])?,
            link,
        ))
    }
    fn request(&self) -> Value {
        json!({"worktreeId":self.id})
    }
    fn wait(&self, id: u64) -> Value {
        json!({"worktreeId":self.id,"attemptId":id})
    }
    fn state(&self) -> Result<State> {
        let epoch = self
            .store
            .repo_settings_registration(&self.project)?
            .unwrap();
        let target = Target::capture(&self.store, &self.project, &self.work.path, &epoch)?;
        Ok(target.state(&self.store)?)
    }
    fn branch(&self) -> Result<String> {
        git(&self.work.path, &["branch", "--show-current"])
    }
    async fn begin(&self, peer: &mut Peer, request: &str) -> Result<TcpStream> {
        peer.send(request, RETRY, self.request()).await?;
        let (mut socket, _) =
            tokio::time::timeout(Duration::from_secs(12), self.listener.accept()).await??;
        let mut header = Vec::new();
        while !header.ends_with(b"\r\n\r\n") {
            header.push(socket.read_u8().await?);
            anyhow::ensure!(header.len() <= 8192);
        }
        let header = String::from_utf8(header)?.to_ascii_lowercase();
        assert!(header.starts_with("post /api/generate "));
        let len = header
            .lines()
            .find_map(|s| s.strip_prefix("content-length: "))
            .unwrap()
            .parse::<usize>()?;
        anyhow::ensure!(len <= 8192);
        let mut bytes = vec![0; len];
        socket.read_exact(&mut bytes).await?;
        let packet: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(packet["prompt"], REVIEWED);
        assert_eq!(packet["model"], "local:test");
        assert_eq!(packet["stream"], false);
        for secret in [
            self.work.path.to_str().unwrap(),
            self.project.path.to_str().unwrap(),
            "sensitive-work-token",
        ] {
            assert!(!packet.to_string().contains(secret));
        }
        Ok(socket)
    }
}

async fn respond(mut socket: TcpStream, slug: &str) -> Result<()> {
    let body = json!({"done":true,"response":json!({"branch":slug}).to_string()}).to_string();
    let message = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    socket.write_all(message.as_bytes()).await?;
    Ok(())
}

async fn receive(peer: &mut Peer) -> Result<Value> {
    loop {
        let value = peer.recv().await?;
        if value["_keepalive"] == true {
            continue;
        }
        anyhow::ensure!(value["ok"] == true, "Unexpected reply: {value}");
        return Ok(value["result"].clone());
    }
}

#[tokio::test]
async fn approved_single_flight_renames_only_the_linked_ref_preserving_index_work_and_logs()
-> Result<()> {
    let f = Fixture::new().await?;
    let cwd = &f.work.path;
    fs::write(cwd.join("file"), "staged sensitive-work-token")?;
    git(cwd, &["add", "file"])?;
    fs::write(cwd.join("file"), "unstaged sensitive-work-token")?;
    fs::write(cwd.join("new"), "untracked sensitive-work-token")?;
    let admin = PathBuf::from(git(cwd, &["rev-parse", "--absolute-git-dir"])?);
    let index = fs::read(admin.join("index"))?;
    let common = f.project.path.join(".git");
    let previous = fs::read(common.join("logs/refs/heads").join(&f.old))?;
    let marker = f.project.path.join("hook-ran");
    for name in [
        "reference-transaction",
        "post-checkout",
        "post-index-change",
    ] {
        let hook = common.join("hooks").join(name);
        fs::write(
            &hook,
            format!("#!/bin/sh\necho invoked > '{}'\nexit 7\n", marker.display()),
        )?;
        fs::set_permissions(hook, fs::Permissions::from_mode(0o700))?;
    }
    let mobile = f.store.profile_dir().join("phone");
    let (_host, link) = f.serve("runtime", Some(&mobile))?;
    let mut peer = Peer::open(&link).await?;
    let mut another = Peer::open(&link).await?;
    let mut observer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert_eq!(
        phone.call(RETRY, f.request()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(RETRY, json!({"worktreeId":"unapproved"})).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(RETRY, json!({"worktreeId":f.id,"branch":"other"}))
            .await?["error"]["code"],
        "invalid_params"
    );
    let ready = inspect(
        Offer::read_file(&link)?,
        RuntimeRequest::AutoName(Request {
            command: Action::Availability {
                worktree_id: f.id.clone(),
            },
        }),
    )
    .await?;
    assert_eq!(
        ready["result"],
        json!({"available":true,"runningAttemptId":null}),
        "{ready}"
    );
    let socket = f.begin(&mut peer, "first").await?;
    let active = another.call(READ, f.request()).await?;
    let id = active["result"]["runningAttemptId"].as_u64().unwrap();
    assert!(observer.call(WAIT, f.wait(id + 1)).await?["result"].is_null());
    observer.send("waiting", WAIT, f.wait(id)).await?;
    another.send("second", RETRY, f.request()).await?;
    assert!(
        tokio::time::timeout(Duration::from_millis(350), f.listener.accept())
            .await
            .is_err()
    );
    respond(socket, "repair-search-dialog").await?;
    let result = receive(&mut peer).await?;
    assert_eq!(result["outcome"], json!({"kind":"renamed"}), "{result}");
    assert_eq!(result["attemptId"], id);
    assert_eq!(receive(&mut observer).await?, result);
    assert_eq!(receive(&mut another).await?, result);
    assert_eq!(f.branch()?, "repair-search-dialog");
    assert_eq!(
        git(cwd, &["rev-parse", "HEAD"])?,
        f.work.head.clone().unwrap()
    );
    assert_eq!(git(&f.project.path, &["branch", "--show-current"])?, "main");
    assert!(!common.join("refs/heads").join(&f.old).exists());
    assert!(fs::read(common.join("logs/refs/heads/repair-search-dialog"))?.starts_with(&previous));
    assert_eq!(fs::read(admin.join("index"))?, index);
    assert_eq!(
        fs::read_to_string(cwd.join("file"))?,
        "unstaged sensitive-work-token"
    );
    assert_eq!(
        fs::read_to_string(cwd.join("new"))?,
        "untracked sensitive-work-token"
    );
    assert!(!marker.exists());
    assert_eq!(
        f.store.project_metadata(&f.project)?[cwd].name.as_deref(),
        Some("Repair search dialog")
    );
    assert_eq!(f.state()?, State::Renamed);
    assert!(peer.call(WAIT, f.wait(id)).await?["result"].is_null());
    assert_eq!(
        peer.call(READ, f.request()).await?["result"]["available"],
        false
    );
    assert_eq!(
        peer.call(RETRY, f.request()).await?["result"]["outcome"]["reason"],
        "already-named"
    );
    Ok(())
}

#[tokio::test]
async fn dismiss_while_generating_survives_restart_and_rejects_reused_checkout() -> Result<()> {
    let f = Fixture::new().await?;
    let (host, link) = f.serve("runtime", None)?;
    let mut first = Peer::open(&link).await?;
    let mut second = Peer::open(&link).await?;
    let pending = f.begin(&mut first, "pending").await?;
    let active = second.call(READ, f.request()).await?["result"]["runningAttemptId"]
        .as_u64()
        .unwrap();
    assert_eq!(
        second.call(DISMISS, f.request()).await?["result"]["dismissed"],
        true
    );
    let result = receive(&mut first).await?;
    assert_eq!(result["outcome"]["reason"], "name-chosen");
    drop(pending);
    assert_eq!(f.branch()?, f.old);
    assert_eq!(f.state()?, State::Dismissed);
    drop(host);
    let (_next, link) = f.serve("restart", None)?;
    let mut peer = Peer::open(&link).await?;
    assert!(peer.call(WAIT, f.wait(active)).await?["result"].is_null());
    assert_eq!(
        peer.call(READ, f.request()).await?["result"]["available"],
        false
    );
    assert_eq!(
        peer.call(RETRY, f.request()).await?["result"]["outcome"]["reason"],
        "name-chosen"
    );
    assert_eq!(
        peer.call(DISMISS, f.request()).await?["result"]["dismissed"],
        true
    );
    let path = f.work.path.to_str().unwrap();
    git(&f.project.path, &["worktree", "remove", path])?;
    git(&f.project.path, &["worktree", "add", path, &f.old])?;
    assert_eq!(
        peer.call(RETRY, f.request()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(f.branch()?, f.old);
    Ok(())
}

#[tokio::test]
async fn failure_retry_rechecks_ownership_checkout_and_existing_refs_without_overwriting()
-> Result<()> {
    let f = Fixture::new().await?;
    let (host, link) = f.serve("runtime", None)?;
    let mut peer = Peer::open(&link).await?;
    let socket = f.begin(&mut peer, "failure").await?;
    drop(socket);
    assert_eq!(receive(&mut peer).await?["outcome"]["kind"], "failed");
    assert_eq!(f.state()?, State::Failed);
    assert_eq!(f.branch()?, f.old);
    drop(host);
    let (_host, link) = f.serve("recovered", None)?;
    let mut peer = Peer::open(&link).await?;
    let socket = f.begin(&mut peer, "invalid").await?;
    respond(socket, "../main").await?;
    assert_eq!(
        receive(&mut peer).await?["outcome"]["reason"],
        "no-distinct-name"
    );
    assert_eq!(f.branch()?, f.old);

    let socket = f.begin(&mut peer, "conflict").await?;
    git(&f.project.path, &["branch", "reserved-name"])?;
    let occupied = f.project.path.join(".git/refs/heads/reserved-name");
    let prior = fs::read(&occupied)?;
    respond(socket, "reserved-name").await?;
    assert_eq!(
        receive(&mut peer).await?["outcome"]["reason"],
        "no-distinct-name"
    );
    assert_eq!(fs::read(&occupied)?, prior);
    assert_eq!(f.branch()?, f.old);

    let socket = f.begin(&mut peer, "locked").await?;
    let admin = PathBuf::from(git(&f.work.path, &["rev-parse", "--absolute-git-dir"])?);
    let lock = admin.join("HEAD.lock");
    fs::write(&lock, "owner-reservation")?;
    respond(socket, "resolve-conflict").await?;
    assert_eq!(receive(&mut peer).await?["outcome"]["kind"], "deferred");
    assert_eq!(fs::read_to_string(&lock)?, "owner-reservation");
    assert!(
        !f.project
            .path
            .join(".git/refs/heads/resolve-conflict")
            .exists()
    );
    assert_eq!(f.branch()?, f.old);
    fs::remove_file(lock)?;

    let socket = f.begin(&mut peer, "switched").await?;
    git(&f.work.path, &["switch", "-q", "-c", "chosen-by-owner"])?;
    respond(socket, "should-not-apply").await?;
    assert_eq!(
        receive(&mut peer).await?["outcome"]["reason"],
        "branch-changed"
    );
    assert_eq!(f.branch()?, "chosen-by-owner");
    assert!(
        f.project
            .path
            .join(".git/refs/heads")
            .join(&f.old)
            .is_file()
    );
    assert!(
        !f.project
            .path
            .join(".git/refs/heads/should-not-apply")
            .exists()
    );
    Ok(())
}

#[tokio::test]
async fn an_upstream_added_mid_generation_keeps_the_original_name() -> Result<()> {
    let f = Fixture::new().await?;
    let (_host, link) = f.serve("runtime", None)?;
    let mut peer = Peer::open(&link).await?;
    let socket = f.begin(&mut peer, "upstream").await?;
    git(
        &f.work.path,
        &["config", &format!("branch.{}.remote", f.old), "origin"],
    )?;
    git(
        &f.work.path,
        &[
            "config",
            &format!("branch.{}.merge", f.old),
            &format!("refs/heads/{}", f.old),
        ],
    )?;
    respond(socket, "fix-prompt").await?;
    assert_eq!(
        receive(&mut peer).await?["outcome"]["reason"],
        "branch-pushed"
    );
    assert_eq!(f.branch()?, f.old);
    assert_eq!(
        peer.call(READ, f.request()).await?["result"]["available"],
        false
    );
    assert_eq!(
        peer.call(RETRY, f.request()).await?["result"]["outcome"]["reason"],
        "branch-pushed"
    );
    assert!(!f.project.path.join(".git/refs/heads/fix-prompt").exists());
    Ok(())
}

#[tokio::test]
async fn same_tip_checkout_switch_away_and_back_requires_a_new_review() -> Result<()> {
    let f = Fixture::new().await?;
    let (_host, link) = f.serve("review", None)?;
    let mut peer = Peer::open(&link).await?;
    let socket = f.begin(&mut peer, "original").await?;
    git(&f.work.path, &["switch", "-q", "-c", "temporary"])?;
    git(&f.work.path, &["switch", "-q", &f.old])?;
    respond(socket, "must-not-land").await?;
    assert_eq!(
        receive(&mut peer).await?["outcome"]["reason"],
        "branch-changed"
    );
    assert_eq!(f.branch()?, f.old);
    assert!(
        !f.project
            .path
            .join(".git/refs/heads/must-not-land")
            .exists()
    );
    Ok(())
}
