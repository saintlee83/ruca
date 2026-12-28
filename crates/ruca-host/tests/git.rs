use anyhow::Result;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ruca_remote::{GitOperation as Op, Offer, RuntimeRequest, inspect};
use ruca_workspace::{ProjectKind, Store};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use tempfile::tempdir;

#[cfg(unix)]
#[path = "../../ruca-sessions/tests/fixtures/program.rs"]
mod program;
#[path = "support/root_pin.rs"]
mod root_pin;

struct Host(Child);
impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn start(profile: &Path, root: &Path, link: &Path, mobile: &Path) -> Result<Host> {
    start_with(profile, root, link, mobile, &["--share-git"])
}
fn start_with(
    profile: &Path,
    root: &Path,
    link: &Path,
    mobile: &Path,
    grants: &[&str],
) -> Result<Host> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    for grant in grants {
        command.arg(grant).arg(root);
    }
    start_command(profile, link, mobile, command)
}
fn start_command(profile: &Path, link: &Path, mobile: &Path, mut command: Command) -> Result<Host> {
    let mut child = Host(
        command
            .env("RUCA_HOME", profile)
            .arg("--pairing-file")
            .arg(link)
            .arg("--mobile-pairing-file")
            .arg(mobile)
            .stdout(Stdio::null())
            .spawn()?,
    );
    let end = Instant::now() + Duration::from_secs(10);
    while !(link.exists() && mobile.exists()) {
        anyhow::ensure!(
            child.0.try_wait()?.is_none() && Instant::now() < end,
            "Host failed to start"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(child)
}
fn git(cwd: &Path, args: &[&str]) -> Result<String> {
    let o = Command::new("git").arg("-C").arg(cwd).args(args).output()?;
    anyhow::ensure!(
        o.status.success(),
        "fixture Git failed: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    Ok(String::from_utf8(o.stdout)?.trim().to_owned())
}

#[tokio::test]
async fn shared_git_reads_status_history_blobs_and_authorization_from_an_actual_repo() -> Result<()>
{
    inspect_actual_repo("sha1").await
}

#[tokio::test]
async fn shared_sha256_git_reads_native_objects_and_checks_worktree_boundaries() -> Result<()> {
    inspect_actual_repo("sha256").await
}

#[tokio::test]
async fn local_branches_map_only_shared_checkouts_in_the_same_repository() -> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path();
    let profile = home.join("profile");
    let store = Store::new(profile.clone());
    let primary = home.join("project");
    let other = home.join("unrelated");
    for root in [&primary, &other] {
        fs::create_dir(root)?;
        git(root, &["init", "-q", "-b", "main"])?;
        store.add(root)?;
    }
    let project = store.get(&primary)?;
    let link = profile.join("owner.link");
    let mobile = profile.join("mobile.link");
    let start = |roots: &[&Path]| {
        let mut host = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        for root in roots {
            host.arg("--share-git").arg(root);
        }
        start_command(&profile, &link, &mobile, host)
    };
    let query = || {
        inspect(
            Offer::read_file(&link).unwrap(),
            RuntimeRequest::Git {
                worktree: primary.to_str().unwrap().into(),
                operation: Op::Branches,
            },
        )
    };
    let host = start(&[&primary, &other])?;
    let unborn = query().await?;
    assert_eq!(
        unborn["result"],
        json!({"current":null,"branches":[],"committedAt":{},"worktreePaths":{"main":project.path}})
    );
    drop(host);
    fs::remove_file(&link)?;
    fs::remove_file(&mobile)?;
    git(
        &primary,
        &[
            "-c",
            "user.name=Owner",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "-qm",
            "First",
        ],
    )?;
    let shown = store.create_worktree(&project, "shown", Some(&home.join("shown")))?;
    store.create_worktree(&project, "private", Some(&home.join("private")))?;
    let _host = start(&[&primary, &shown.path, &other])?;
    let occupied = || json!({"main":project.path,"shown":shown.path});
    assert_eq!(query().await?["result"]["worktreePaths"], occupied());
    git(&shown.path, &["checkout", "-q", "--detach"])?;
    assert_eq!(
        query().await?["result"]["worktreePaths"],
        json!({"main":project.path})
    );
    Ok(())
}

async fn inspect_actual_repo(format: &str) -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let foreign = tmp.path().join("foreign");
    fs::create_dir(&repo)?;
    fs::create_dir(&foreign)?;
    git(
        &repo,
        &[
            "init",
            "-q",
            "-b",
            "main",
            &format!("--object-format={format}"),
        ],
    )?;
    git(&repo, &["config", "user.name", "Owner"])?;
    git(&repo, &["config", "user.email", "fixture@example.invalid"])?;
    fs::write(repo.join("doc"), "old\n")?;
    fs::write(repo.join("original.txt"), "rename me\n")?;
    fs::write(repo.join("large"), vec![b'x'; 256 * 1024 + 1])?;
    fs::write(repo.join("binary"), [1, 0, 2])?;
    fs::write(
        repo.join(".gitattributes"),
        "doc diff=fixture filter=fixture\n",
    )?;
    git(&repo, &["add", "."])?;
    git(&repo, &["commit", "-qm", "first"])?;
    let base = git(&repo, &["rev-parse", "HEAD"])?;
    assert_eq!(base.len(), if format == "sha256" { 64 } else { 40 });
    let store = Store::new(profile.clone());
    let project = store.add(&repo)?;
    let active = store.create_worktree(&project, "topic", Some(&wt))?;
    fs::write(active.path.join("doc"), "old\n새 줄\n")?;
    git(&wt, &["mv", "original.txt", "renamed.txt"])?;
    git(&wt, &["add", "doc"])?;
    git(&wt, &["commit", "-qm", "second"])?;
    let tip = git(&wt, &["rev-parse", "HEAD"])?;
    git(&repo, &["tag", "-a", "release", "-m", "release", &base])?;
    git(&repo, &["update-ref", "refs/remotes/origin/main", &base])?;
    git(
        &repo,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    )?;
    fs::write(wt.join("doc"), "staged\n")?;
    git(&wt, &["add", "doc"])?;
    fs::write(wt.join("doc"), "not committed\n")?;
    fs::write(wt.join("other"), "other\n")?;
    fs::write(wt.join(".gitignore"), "*.cache\n")?;
    fs::write(wt.join("test.cache"), "ignored")?;
    let nested = wt.join("private");
    fs::create_dir(&nested)?;
    fs::write(nested.join("private-name.txt"), "private")?;
    store.add_as(&nested, ProjectKind::Folder)?;
    store.add_as(&foreign, ProjectKind::Folder)?;
    #[cfg(unix)]
    {
        let cmd = tmp.path().join("external-filter");
        fs::write(&cmd, "#!/bin/sh\ntouch \"$0.called\"\ncat\n")?;
        crate::program::executable(&cmd)?;
        for setting in [
            "core.fsmonitor",
            "filter.fixture.clean",
            "diff.fixture.command",
            "diff.fixture.textconv",
        ] {
            git(&repo, &["config", setting, cmd.to_str().unwrap()])?;
        }
        std::os::unix::fs::symlink(&foreign, wt.join("alias"))?;
    }
    let runtime = profile.join("runtime.link");
    let mobile = profile.join("mobile.link");
    let _host = start(&profile, &wt, &runtime, &mobile)?;
    let request = |tree: &Path, op| RuntimeRequest::Git {
        worktree: tree.to_str().unwrap().into(),
        operation: op,
    };
    let read = |op| inspect(Offer::read_file(&runtime).unwrap(), request(&wt, op));
    let activity = || read(Op::MutationInFlight);
    let conflict = || read(Op::ConflictOperation);
    assert_eq!(activity().await?["result"], json!({"inFlight":false}));
    assert_eq!(conflict().await?["result"], "unknown");
    for op in [Op::ConflictOperation, Op::MutationInFlight] {
        let denied = inspect(Offer::read_file(&runtime)?, request(&repo, op)).await?;
        assert_eq!(denied["ok"], false, "{denied}");
    }
    let listed = read(Op::Branches).await?;
    assert_eq!(listed["result"]["current"], "topic", "{listed}");
    assert_eq!(listed["result"]["branches"], json!(["topic", "main"]));
    assert_eq!(
        listed["result"]["worktreePaths"],
        json!({"topic":active.path})
    );
    let refs = read(Op::Refs {
        query: Some("REFS/REMOTES".into()),
    })
    .await?;
    assert_eq!(
        refs["result"],
        json!([{"id":"refs/remotes/origin/main","name":"origin/main","revision":base,"category":"remote branches"}])
    );
    let tags = read(Op::Refs {
        query: Some("release".into()),
    })
    .await?;
    assert_eq!(tags["result"][0]["revision"], base);
    let compare = |name: &str| Op::BranchCompare {
        base_ref: name.into(),
    };
    let branch = read(compare("origin/main")).await?;
    let summary = &branch["result"]["summary"];
    assert_eq!(summary["status"], "ready", "{branch}");
    assert_eq!(summary["mergeBase"], base);
    assert_eq!(summary["headOid"], tip);
    assert_eq!(summary["commitsAhead"], 1);
    assert_eq!(summary["commitsBehind"], 0);
    assert_eq!(summary["changedFiles"], 2);
    let commit = |id: &str| Op::CommitCompare { commit: id.into() };
    let wrong_width = if format == "sha256" {
        tip[..40].to_owned()
    } else {
        format!("{tip}{:024}", 0)
    };
    assert_eq!(
        read(commit(&wrong_width)).await?["error"]["code"],
        "invalid_params"
    );
    let changed = read(commit(&tip)).await?;
    let entries = changed["result"]["entries"].as_array().unwrap();
    assert_eq!(changed["result"]["summary"]["parentOid"], base);
    assert_eq!(changed["result"]["entries"], branch["result"]["entries"]);
    assert!(
        entries
            .iter()
            .any(|v| v["path"] == "doc" && v["added"] == 1 && v["removed"] == 0)
    );
    assert!(entries.iter().any(|v| v["path"] == "renamed.txt"
        && v["status"] == "renamed"
        && v["oldPath"] == "original.txt"));
    let root = read(commit(&base)).await?;
    assert_eq!(root["result"]["summary"]["baseRef"], "empty tree");
    assert_eq!(root["result"]["summary"]["parentOid"], Value::Null);
    let root_rows = root["result"]["entries"].as_array().unwrap();
    assert!(root_rows.iter().all(|v| v["status"] == "added"));
    for name in ["binary", "large"] {
        assert!(
            root_rows
                .iter()
                .any(|v| v["path"] == name && v.get("added").is_none())
        );
    }
    assert_eq!(
        read(commit(&"1".repeat(base.len()))).await?["result"]["summary"]["status"],
        "invalid-commit"
    );
    assert_eq!(
        read(compare("missing")).await?["result"]["summary"]["status"],
        "invalid-base"
    );
    assert_eq!(
        read(compare("refs/heads/../../private")).await?["ok"],
        false
    );
    let s = read(Op::Status { ignored: true }).await?;
    let rows = s["result"]["entries"].as_array().unwrap();
    assert!(
        rows.iter()
            .any(|r| r["path"] == "doc" && r["area"] == "staged")
    );
    assert!(
        rows.iter()
            .any(|r| r["path"] == "doc" && r["area"] == "unstaged")
    );
    assert!(
        rows.iter()
            .any(|r| r["path"] == "other" && r["status"] == "untracked")
    );
    assert!(
        s["result"]["ignoredPaths"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "test.cache")
    );
    assert!(!s.to_string().contains("private-name"));
    let history = |skip, refs, token| Op::History {
        limit: Some(1),
        skip: Some(skip),
        refs,
        all: false,
        token,
    };
    let log = read(history(0, vec![], None)).await?;
    let r = &log["result"];
    assert_eq!(r["items"][0]["id"], tip);
    assert_eq!(r["items"][0]["parentIds"], json!([base]));
    assert_eq!(r["hasMore"], true);
    let token = r["historyToken"].as_str().unwrap().to_owned();
    assert_eq!(
        read(history(1, vec![], Some(token))).await?["result"]["items"][0]["id"],
        base
    );
    let compared = |name: &str, branch_only, skip| Op::HistoryWithBase {
        limit: Some(1),
        skip: Some(skip),
        refs: vec![],
        all: false,
        token: None,
        base_ref: Some(name.to_owned()),
        branch_only,
    };
    let raw = read(compared("release", false, 0)).await?;
    assert_eq!(
        raw["result"]["baseRef"],
        json!({"id":"refs/tags/release","name":"release","category":"tags","revision":base})
    );
    assert_eq!(raw["result"]["hasMore"], true);
    let page = read(compared("main", true, 0)).await?;
    let page = &page["result"];
    assert_eq!(page["items"][0]["id"], tip);
    assert_eq!(page["items"][0]["pushed"], false);
    assert_eq!(
        page["items"][0]["statistics"],
        json!({"files":2,"insertions":1,"deletions":0})
    );
    assert_eq!(page["branch"]["ahead"], 1);
    assert_eq!(page["branch"]["behind"], 0);
    assert_eq!(page["branch"]["unpushed"], 1);
    assert_eq!(page["hasMore"], false);
    assert!(page.get("historyToken").is_none());
    assert_eq!(
        read(compared("main", true, 1)).await?["result"]["items"],
        json!([])
    );
    assert_eq!(
        read(compared("topic", true, 0)).await?["result"]["hasMore"],
        true
    );
    assert_eq!(
        read(compared("missing", true, 0)).await?["result"]["hasMore"],
        true
    );
    assert_eq!(
        read(compared("refs/secrets/hidden", true, 0)).await?["error"]["code"],
        "invalid_params"
    );
    git(&repo, &["update-ref", "refs/remotes/origin/topic", &tip])?;
    let published = read(compared("main", true, 0)).await?;
    assert_eq!(published["result"]["items"][0]["pushed"], true);
    assert_eq!(published["result"]["branch"]["unpushed"], 0);
    git(&repo, &["update-ref", "-d", "refs/remotes/origin/topic"])?;
    git(&repo, &["config", "branch.topic.remote", "."])?;
    git(&repo, &["config", "branch.topic.merge", "refs/heads/main"])?;
    let tracked = read(compared("main", true, 0)).await?;
    let tracked = &tracked["result"];
    assert_eq!(tracked["remoteRef"]["id"], "refs/heads/main");
    assert_eq!(tracked["mergeBase"], base);
    assert_eq!(tracked["hasOutgoingChanges"], true);
    assert_eq!(tracked["hasIncomingChanges"], false);
    assert!(tracked.get("baseRef").is_none());
    git(&repo, &["config", "--unset", "branch.topic.remote"])?;
    git(&repo, &["config", "--unset", "branch.topic.merge"])?;
    let same_oid = read(compared(&tip, true, 0)).await?;
    assert_eq!(same_oid["result"]["branch"]["ahead"], 0, "{same_oid}");
    assert_eq!(same_oid["result"]["items"], json!([]));
    let pinned = read(history(0, vec![], None)).await?["result"]["historyToken"]
        .as_str()
        .unwrap()
        .to_owned();
    let local = git2::Repository::open(&wt)?;
    local.reference(
        "refs/heads/topic",
        git2::Oid::from_str_ext(&base, local.object_format())?,
        true,
        "fixture branch move",
    )?;
    assert_eq!(
        read(history(0, vec![], Some(pinned))).await?["result"]["items"][0]["id"],
        tip
    );
    assert_eq!(
        read(history(0, vec![], None)).await?["result"]["items"][0]["id"],
        base
    );
    local.reference(
        "refs/heads/topic",
        git2::Oid::from_str_ext(&tip, local.object_format())?,
        true,
        "restore fixture branch",
    )?;
    let stale = read(history(0, vec![], Some("old".into()))).await?;
    assert_eq!(stale["result"]["historyChanged"], true);
    assert_eq!(
        read(history(0, vec!["refs/heads/main".into()], None)).await?["result"]["items"][0]["id"],
        base
    );
    assert_eq!(
        read(history(0, vec!["HEAD:path".into()], None)).await?["ok"],
        false
    );
    let diff = |path: &str| Op::CommitDiff {
        commit: tip.clone(),
        parent: Some(base.clone()),
        path: path.into(),
        old_path: None,
    };
    let side = |left: &str, right: &str| Op::BranchDiff {
        merge_base: left.into(),
        head: right.into(),
        path: "renamed.txt".into(),
        old_path: Some("original.txt".into()),
    };
    let moved = read(side(&base, &tip)).await?;
    assert_eq!(moved["result"]["originalContent"], "rename me\n");
    assert_eq!(moved["result"]["modifiedContent"], "rename me\n");
    assert_eq!(read(side(&tip, &base)).await?["ok"], false);
    let file = read(diff("doc")).await?;
    assert_eq!(file["result"]["originalContent"], "old\n");
    assert_eq!(file["result"]["modifiedContent"], "old\n새 줄\n");
    assert_eq!(read(diff("large")).await?["result"]["tooLarge"], true);
    assert_eq!(read(diff("binary")).await?["result"]["kind"], "binary");
    for path in [
        "../private/doc",
        "/tmp/doc",
        ".git/config",
        "C:\\private",
        "doc:ads",
    ] {
        assert_eq!(read(diff(path)).await?["ok"], false);
    }
    let blame = |head| Op::Blame {
        path: "doc".into(),
        known_head: head,
    };
    let annotated = read(blame(None)).await?;
    let b = &annotated["result"];
    assert_eq!(b["kind"], "ready", "{annotated}");
    assert_eq!(b["ranges"], json!([1, 1, 0, 2, 1, 1]));
    assert_eq!(b["headText"], "old\n새 줄\n");
    assert_eq!(read(blame(Some(tip))).await?["result"]["kind"], "unchanged");
    #[cfg(unix)]
    assert!(!tmp.path().join("external-filter.called").exists());
    for other in [&repo, &foreign] {
        assert_eq!(
            inspect(Offer::read_file(&runtime)?, request(other, Op::Branches)).await?["error"]["code"],
            "permission_denied"
        );
    }
    let mobile = fs::read_to_string(mobile)?;
    let mut hint: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD.decode(mobile.trim().strip_prefix("ruca://pair?code=").unwrap())?,
    )?;
    hint["scope"] = "runtime".into();
    let forged = format!(
        "ruca://pair?code={}",
        URL_SAFE_NO_PAD.encode(hint.to_string())
    );
    for op in [
        Op::Branches,
        Op::Diff {
            path: "doc".into(),
            staged: true,
            compare_against_head: false,
            old_path: None,
        },
    ] {
        assert_eq!(
            inspect(Offer::read(forged.as_bytes())?, request(&wt, op)).await?["error"]["code"],
            "permission_denied"
        );
    }
    store.set_archived(&project, &wt, true)?;
    assert_eq!(
        read(Op::Branches).await?["error"]["code"],
        "permission_denied"
    );
    store.set_archived(&project, &wt, false)?;
    fs::write(
        repo.join(".git/objects/info/alternates"),
        foreign.to_string_lossy().as_bytes(),
    )?;
    assert_eq!(
        read(Op::Branches).await?["error"]["code"],
        "permission_denied"
    );
    fs::remove_file(repo.join(".git/objects/info/alternates"))?;
    store.remove(&project.path)?;
    assert_eq!(
        read(Op::Branches).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[tokio::test]
async fn ignored_path_scope_and_upstream_policy_match_local_git() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let wt = tmp.path().join("shared");
    let foreign = tmp.path().join("elsewhere");
    fs::create_dir(&wt)?;
    fs::create_dir(&foreign)?;
    git(&wt, &["init", "-q", "-b", "main"])?;
    git(&wt, &["config", "user.name", "Owner"])?;
    git(&wt, &["config", "user.email", "owner@example.invalid"])?;
    fs::create_dir(wt.join("tracked-dir"))?;
    fs::write(wt.join("tracked-dir/member"), "tracked\n")?;
    fs::write(wt.join("tracked.cache"), "tracked, even when ignored\n")?;
    git(&wt, &["add", "."])?;
    git(&wt, &["commit", "-qm", "base"])?;
    let base = git(&wt, &["rev-parse", "HEAD"])?;
    git(&wt, &["checkout", "-qb", "topic"])?;
    fs::write(wt.join("change"), "committed patch\n")?;
    git(&wt, &["add", "change"])?;
    git(&wt, &["commit", "-qm", "local edit"])?;
    let head = git(&wt, &["rev-parse", "HEAD"])?;
    fs::write(
        wt.join(".gitignore"),
        "*.cache\n!important.cache\ntracked-dir/\n",
    )?;
    let nested = wt.join("private");
    fs::create_dir(&nested)?;
    let sub = wt.join("subrepo");
    fs::create_dir(&sub)?;
    git(&sub, &["init", "-q"])?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(&foreign, wt.join("alias"))?;
    let store = Store::new(profile.clone());
    store.add(&wt)?;
    store.add_as(&nested, ProjectKind::Folder)?;
    store.add_as(&foreign, ProjectKind::Folder)?;
    let runtime = profile.join("runtime.link");
    let mobile = profile.join("mobile.link");
    let _host = start(&profile, &wt, &runtime, &mobile)?;
    let read = |op| {
        inspect(
            Offer::read_file(&runtime).unwrap(),
            RuntimeRequest::Git {
                worktree: wt.to_str().unwrap().into(),
                operation: op,
            },
        )
    };
    let check = |paths: &[&str]| Op::CheckIgnored {
        paths: paths.iter().map(|p| (*p).into()).collect(),
    };
    let mut candidates = vec![
        "a.cache",
        "tracked.cache",
        "important.cache",
        "a.cache",
        "tracked-dir",
        "tracked-dir/",
        "tracked-dir/member",
        "tracked-dir/new",
        "private/private.cache",
        "subrepo/foreign.cache",
        "missing.cache/",
    ];
    if cfg!(unix) {
        candidates.push("alias/foreign.cache");
    }
    let ignored = read(check(&candidates)).await?;
    assert_eq!(
        ignored["result"],
        json!(["a.cache", "tracked-dir/new", "missing.cache/"]),
        "{ignored}"
    );
    for bad in ["../private.cache", "/foreign.cache", ".Git/hidden", ""] {
        assert_eq!(read(check(&[bad])).await?["ok"], false);
    }
    assert_eq!(read(check(&[])).await?["result"], json!([]));
    let normal = || Op::UpstreamStatus { push_target: None };
    let target = |r: &str, b: &str| Op::UpstreamStatus {
        push_target: Some((r.into(), b.into())),
    };
    let no = json!({"hasUpstream":false,"ahead":0,"behind":0});
    assert_eq!(read(normal()).await?["result"], no);
    assert_eq!(
        read(target("fork", "new")).await?["result"],
        json!({"hasUpstream":false,"upstreamName":"fork/new","ahead":0,"behind":0,"hasConfiguredPushTarget":true})
    );
    for (r, b) in [
        ("../bad", "branch"),
        ("origin", "../main"),
        ("origin", "HEAD"),
        ("origin", "-head"),
    ] {
        assert_eq!(read(target(r, b)).await?["ok"], false);
    }
    git(
        &wt,
        &[
            "remote",
            "add",
            "origin",
            "https://example.invalid/upstream.git",
        ],
    )?;
    git(&wt, &["update-ref", "refs/remotes/origin/main", &base])?;
    git(&wt, &["branch", "--set-upstream-to=origin/main", "topic"])?;
    assert_eq!(
        read(normal()).await?["result"],
        json!({"hasUpstream":true,"upstreamName":"origin/main","ahead":1,"behind":0})
    );
    git(&wt, &["update-ref", "refs/remotes/origin/topic", &head])?;
    assert_eq!(
        read(normal()).await?["result"],
        json!({"hasUpstream":true,"upstreamName":"origin/topic","ahead":0,"behind":0})
    );
    git(&wt, &["update-ref", "-d", "refs/remotes/origin/topic"])?;
    git(&wt, &["branch", "--set-upstream-to=main", "topic"])?;
    assert_eq!(
        read(normal()).await?["result"],
        json!({"hasUpstream":true,"upstreamName":"main","ahead":1,"behind":0})
    );
    git(&wt, &["tag", "main", &base])?;
    assert_eq!(
        read(normal()).await?["result"]["upstreamName"],
        "heads/main"
    );
    git(&wt, &["tag", "-d", "main"])?;
    git(&wt, &["branch", "--unset-upstream", "topic"])?;
    git(&wt, &["config", "branch.topic.remote", "fork"])?;
    git(&wt, &["config", "branch.topic.merge", "refs/heads/topic"])?;
    assert_eq!(
        read(normal()).await?["result"],
        json!({"hasUpstream":false,"ahead":0,"behind":0,"hasConfiguredPushTarget":true})
    );
    git(&wt, &["config", "branch.topic.base", "fork/topic"])?;
    assert_eq!(read(normal()).await?["result"], no);
    git(
        &wt,
        &["remote", "add", "fork", "https://example.invalid/fork.git"],
    )?;
    git(
        &wt,
        &[
            "config",
            "branch.topic.remote",
            "https://example.invalid/fork.git",
        ],
    )?;
    git(&wt, &["config", "--unset", "branch.topic.base"])?;
    git(&wt, &["update-ref", "refs/remotes/fork/topic", &base])?;
    assert_eq!(
        read(normal()).await?["result"],
        json!({"hasUpstream":true,"upstreamName":"fork/topic","ahead":1,"behind":0})
    );
    // Same delta, distinct commit identity. Only local objects participate in the proof.
    git(&wt, &["checkout", "-qb", "alternate", &base])?;
    git(&wt, &["cherry-pick", "-n", &head])?;
    git(&wt, &["commit", "-qm", "cherry picked"])?;
    git(&wt, &["update-ref", "refs/remotes/path/fork/side", "HEAD"])?;
    git(&wt, &["checkout", "-q", "topic"])?;
    assert_eq!(
        read(target("path/fork", "side")).await?["result"],
        json!({"hasUpstream":true,"upstreamName":"path/fork/side","ahead":1,"behind":1,"behindCommitsArePatchEquivalent":true})
    );
    git(&wt, &["checkout", "-q", "alternate"])?;
    fs::write(wt.join("upstream-only"), "distinct patch")?;
    git(&wt, &["add", "upstream-only"])?;
    git(&wt, &["commit", "-qm", "upstream-only change"])?;
    git(&wt, &["update-ref", "refs/remotes/path/fork/side", "HEAD"])?;
    git(&wt, &["checkout", "-q", "topic"])?;
    assert_eq!(
        read(target("path/fork", "side")).await?["result"],
        json!({"hasUpstream":true,"upstreamName":"path/fork/side","ahead":1,"behind":2,"behindCommitsArePatchEquivalent":false})
    );
    git(&wt, &["checkout", "-q", "--detach", &head])?;
    assert_eq!(read(normal()).await?["result"], no);
    for op in [check(&["a.cache"]), normal()] {
        let out = inspect(
            Offer::read_file(&runtime)?,
            RuntimeRequest::Git {
                worktree: foreign.to_str().unwrap().into(),
                operation: op,
            },
        )
        .await?;
        assert_eq!(out["ok"], false);
    }
    Ok(())
}

#[tokio::test]
async fn path_diff_compares_head_index_and_constrained_worktree_under_separate_grants() -> Result<()>
{
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("topic");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-q", "-b", "main"])?;
    git(&repo, &["config", "user.name", "Fixture"])?;
    git(&repo, &["config", "user.email", "fixture@example.invalid"])?;
    git(&repo, &["config", "core.autocrlf", "false"])?;
    fs::write(repo.join("doc"), "HEAD 내용\n")?;
    fs::write(repo.join("before"), "old name")?;
    fs::write(repo.join("removed-index"), "HEAD fallback")?;
    fs::write(repo.join("conflict"), "conflict base")?;
    fs::write(repo.join("binary"), [1, 0, 2])?;
    fs::write(
        repo.join(".gitattributes"),
        "doc diff=custom filter=custom\n",
    )?;
    git(&repo, &["add", "."])?;
    git(&repo, &["commit", "-qm", "initial"])?;
    let store = Store::new(profile.clone());
    let project = store.add(&repo)?;
    store.create_worktree(&project, "topic", Some(&wt))?;
    git(&wt, &["mv", "before", "after"])?;
    fs::write(wt.join("after"), "new staged name")?;
    fs::write(wt.join("doc"), "index 内容\n")?;
    git(&wt, &["add", "doc", "after"])?;
    git(&wt, &["rm", "--cached", "removed-index"])?;
    fs::write(wt.join("doc"), "working 未提交\n")?;
    fs::write(wt.join("removed-index"), "still in working tree")?;
    {
        let local = git2::Repository::open(&wt)?;
        let mut index = local.index()?;
        let path = Path::new("conflict");
        let mut entry = index.get_path(path, 0).unwrap();
        index.remove(path, 0)?;
        for stage in 1..=3 {
            entry.flags = (entry.flags & !0x3000) | (stage << 12);
            index.add(&entry)?;
        }
        index.write()?;
    }
    fs::write(wt.join("conflict"), "conflict markers")?;
    fs::write(wt.join("-untracked file"), "working only")?;
    fs::write(wt.join("large"), vec![b'x'; 256 * 1024 + 1])?;
    fs::write(wt.join("invalid-utf8"), [0xff, 0xfe])?;
    fs::write(wt.join("document.pdf"), "%PDF-1.7")?;
    fs::write(wt.join("many-lines"), format!("🌊{}", "\n".repeat(120_000)))?;
    fs::write(wt.join("escaped"), vec![1; 256 * 1024])?;
    fs::remove_file(wt.join("binary"))?;
    let private = wt.join("nested");
    fs::create_dir(&private)?;
    fs::write(private.join("doc"), "hidden contents")?;
    store.add_as(&private, ProjectKind::Folder)?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&private, wt.join("alias"))?;
        std::os::unix::fs::symlink(private.join("doc"), wt.join("link"))?;
        // Git must never run a user-configured textconv or checkout command.
        let marker = tmp.path().join("external.called");
        let command = format!("touch '{}'; cat", marker.display());
        git(&repo, &["config", "diff.custom.textconv", &command])?;
        git(&repo, &["config", "filter.custom.smudge", &command])?;
    }
    let request = |worktree: &Path, path: &str, staged, compare_against_head, old: Option<&str>| {
        RuntimeRequest::Git {
            worktree: worktree.to_str().unwrap().into(),
            operation: Op::Diff {
                path: path.into(),
                staged,
                compare_against_head,
                old_path: old.map(str::to_owned),
            },
        }
    };
    let text = |original: &str, modified: &str| json!({"kind":"text","originalContent":original,"modifiedContent":modified,"originalIsBinary":false,"modifiedIsBinary":false});
    for (i, grants) in [
        vec!["--share-git"],
        vec!["--share-files"],
        vec!["--share-git", "--edit-files"],
        vec!["--share-git", "--share-files"],
    ]
    .iter()
    .enumerate()
    {
        let link = profile.join(format!("runtime-{i}"));
        let mobile = profile.join(format!("mobile-{i}"));
        let _host = start_with(&profile, &wt, &link, &mobile, grants)?;
        let read = |path: &str, staged, head, old: Option<&str>| {
            inspect(
                Offer::read_file(&link).unwrap(),
                request(&wt, path, staged, head, old),
            )
        };
        let staged = read("doc", true, false, None).await?;
        let working = read("doc", false, false, None).await?;
        if !grants.contains(&"--share-git") {
            assert_eq!(staged["error"]["code"], "permission_denied");
            assert_eq!(working["error"]["code"], "permission_denied");
            continue;
        }
        assert_eq!(
            staged["result"],
            text("HEAD 내용\n", "index 内容\n"),
            "{staged}"
        );
        assert_eq!(
            read("after", true, false, Some("before")).await?["result"],
            text("old name", "new staged name")
        );
        if grants.len() == 1 {
            assert_eq!(working["error"]["code"], "permission_denied");
            continue;
        }
        assert_eq!(
            working["result"],
            text("index 内容\n", "working 未提交\n"),
            "{working}"
        );
        assert_eq!(
            read("doc", false, true, None).await?["result"],
            text("HEAD 내용\n", "working 未提交\n")
        );
        assert_eq!(
            read("removed-index", false, false, None).await?["result"],
            text("HEAD fallback", "still in working tree")
        );
        assert_eq!(
            read("removed-index", true, false, None).await?["result"],
            text("HEAD fallback", "")
        );
        assert_eq!(
            read("-untracked file", false, false, None).await?["result"],
            text("", "working only")
        );
        assert_eq!(
            read("conflict", false, false, None).await?["result"],
            text("", "conflict markers")
        );
        assert_eq!(
            read("conflict", false, true, None).await?["result"],
            text("conflict base", "conflict markers")
        );
        let deleted = read("binary", false, false, None).await?;
        assert_eq!(deleted["result"]["modifiedDeleted"], true, "{deleted}");
        let huge = read("large", false, false, None).await?;
        assert_eq!(huge["result"]["tooLarge"], true);
        assert!(huge["result"].get("modifiedDeleted").is_none());
        assert_eq!(
            read("invalid-utf8", false, false, None).await?["result"]["modifiedIsBinary"],
            true
        );
        let media = read("document.pdf", false, false, None).await?;
        assert_eq!(media["result"]["modifiedIsBinary"], true);
        assert_eq!(media["result"]["modifiedContent"], "");
        let line_limit = read("many-lines", false, false, None).await?;
        let limit = &line_limit["result"]["largeDiffRenderLimit"];
        assert_eq!(
            limit["lineCounts"],
            json!({"original":0, "modified":120001})
        );
        assert_eq!(limit["lineCountsAreMinimum"]["modified"], true);
        assert_eq!(limit["characterCount"], 120002);
        assert_eq!(line_limit["result"]["modifiedContent"], "");
        assert_eq!(
            read("escaped", false, false, None).await?["error"]["code"],
            "diff_too_large"
        );
        for path in [
            "nested/doc",
            "../repo/doc",
            "doc:stream",
            ".git/config",
            "prn.txt",
            ".orca-create-stage-part/payload",
        ] {
            let reply = read(path, false, false, None).await?;
            assert_eq!(reply["ok"], false, "{path}: {reply}");
            assert!(!reply.to_string().contains("hidden contents"));
        }
        #[cfg(unix)]
        for path in ["alias/doc", "link"] {
            let reply = read(path, false, false, None).await?;
            assert_eq!(reply["ok"], false, "{reply}");
        }
        let other = inspect(
            Offer::read_file(&link)?,
            request(&repo, "doc", true, false, None),
        )
        .await?;
        assert_eq!(other["error"]["code"], "permission_denied");
        store.set_archived(&project, &wt, true)?;
        assert_eq!(
            read("doc", false, false, None).await?["error"]["code"],
            "permission_denied"
        );
        store.set_archived(&project, &wt, false)?;
    }
    #[cfg(unix)]
    assert!(!tmp.path().join("external.called").exists());
    Ok(())
}

#[path = "git/bare.rs"]
mod bare;
#[path = "git/branch_create.rs"]
mod branch_create;

#[path = "git/forge.rs"]
mod forge;
#[path = "git/index_edit.rs"]
mod index_edit;
#[path = "git/local_base_sync.rs"]
mod local_base_sync;
#[path = "git/recover.rs"]
mod recover;
#[path = "git/resolve_conflict.rs"]
mod resolve_conflict;
#[path = "git/sequence.rs"]
mod sequence;
#[path = "git/staged_commit.rs"]
mod staged_commit;
#[path = "git/task_folder.rs"]
mod task_folder;

#[path = "git/repo_settings.rs"]
mod repo_settings;

#[path = "git/search_refs.rs"]
mod search_refs;

#[path = "git/github_check_details.rs"]
mod github_check_details;
#[path = "git/hook_inspection.rs"]
mod hook_inspection;

#[path = "git/hook_sources.rs"]
mod hook_sources;

#[tokio::test]
async fn linked_checkout_removal_preview_is_deepest_first_and_grants_no_deletion() -> Result<()> {
    let tmp = tempdir()?;
    // Git for Windows cannot create checkout paths under a verbatim disk prefix.
    let dir = ruca_workspace::canonical_path(tmp.path())?;
    let profile = dir.join("profile");
    let primary = dir.join("primary");
    let parent = dir.join("parent");
    let nested = parent.join("nested");
    let unrelated = dir.join("parent2");
    fs::create_dir(&primary)?;
    git(&primary, &["init", "-q", "-b", "main"])?;
    git(
        &primary,
        &[
            "-c",
            "user.name=QA",
            "-c",
            "user.email=qa@example.invalid",
            "commit",
            "-qm",
            "fixture",
            "--allow-empty",
        ],
    )?;
    let head = git(&primary, &["rev-parse", "HEAD"])?;
    for (name, path) in [
        ("parent", &parent),
        ("child", &nested),
        ("other", &unrelated),
    ] {
        git(
            &primary,
            &["worktree", "add", "-qb", name, path.to_str().unwrap()],
        )?;
    }
    let store = Store::new(profile.clone());
    store.add_as(&primary, ProjectKind::Git)?;
    let link = dir.join("link");
    let mobile = dir.join("mobile");
    let _host = start_with(
        &profile,
        &parent,
        &link,
        &mobile,
        &["--share-worktree-removal-preview"],
    )?;
    let call = |p: &Path| {
        inspect(
            Offer::read_file(&link).unwrap(),
            RuntimeRequest::PreviewNestedRemoval {
                worktree: p.display().to_string(),
            },
        )
    };
    let rows = call(&parent).await?;
    assert_eq!(
        rows["result"],
        json!([
            {"path":nested,"branch":"refs/heads/child","head":head,"isBare":false,"isMainWorktree":false},
            {"path":parent,"branch":"refs/heads/parent","head":head,"isBare":false,"isMainWorktree":false}
        ])
    );
    assert_eq!(
        call(&unrelated).await?["error"]["code"],
        "permission_denied"
    );
    git(&primary, &["worktree", "lock", nested.to_str().unwrap()])?;
    assert_eq!(call(&parent).await?["error"]["code"], "preview_unavailable");
    git(&primary, &["worktree", "unlock", nested.to_str().unwrap()])?;
    store.remove(&primary)?;
    store.add_as(&primary, ProjectKind::Git)?;
    assert_eq!(call(&parent).await?["error"]["code"], "permission_denied");
    assert!(parent.is_dir() && nested.is_dir() && unrelated.is_dir());
    Ok(())
}

#[tokio::test]
async fn ignored_risk_requires_file_read_and_works_before_the_first_commit() -> Result<()> {
    let t = tempdir()?;
    let root = t.path().join("empty-repo");
    fs::create_dir(&root)?;
    git(&root, &["init", "-q", "-b", "main"])?;
    let profile = t.path().join("profile");
    Store::new(profile.clone()).add(&root)?;
    fs::write(root.join(".gitignore"), ".env*\n*.log\n")?;
    fs::write(
        root.join(".env.development"),
        "private contents never returned",
    )?;
    fs::write(root.join("test.log"), "regenerable")?;
    let read = || RuntimeRequest::Git {
        worktree: root.to_string_lossy().into_owned(),
        operation: Op::AtRiskLocalFiles,
    };
    for (name, grants, granted) in [
        ("git", vec!["--share-git"], false),
        ("files", vec!["--share-git", "--share-files"], true),
    ] {
        let link = profile.join(format!("{name}.link"));
        let mobile = profile.join(format!("{name}-mobile.link"));
        let _host = start_with(&profile, &root, &link, &mobile, &grants)?;
        let reply = inspect(Offer::read_file(&link)?, read()).await?;
        if granted {
            assert_eq!(
                reply["result"],
                json!({"count":1,"paths":[".env.development"],"samplePaths":[".env.development"],"complete":true})
            );
            assert!(!reply.to_string().contains("private contents"));
        } else {
            assert_eq!(reply["error"]["code"], "permission_denied");
        }
        let encoded = fs::read_to_string(&mobile)?;
        let code = encoded.trim().strip_prefix("ruca://pair?code=").unwrap();
        let mut hint: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(code)?)?;
        hint["scope"] = "runtime".into();
        let offer = format!(
            "ruca://pair?code={}",
            URL_SAFE_NO_PAD.encode(hint.to_string())
        );
        assert_eq!(
            inspect(Offer::read(offer.as_bytes())?, read()).await?["error"]["code"],
            "permission_denied"
        );
    }
    Ok(())
}

#[tokio::test]
async fn parent_gitlink_rows_require_the_selected_child_grant_and_drop_after_registration()
-> Result<()> {
    let tmp = tempdir()?;
    let src = tmp.path().join("source");
    let parent = tmp.path().join("parent");
    let profile = tmp.path().join("profile");
    for path in [&src, &parent] {
        fs::create_dir(path)?;
        git(path, &["init", "-q", "-b", "main"])?;
        git(path, &["config", "user.name", "Fixture"])?;
        git(path, &["config", "user.email", "qa@example.invalid"])?;
    }
    fs::write(src.join("doc"), "first\n")?;
    git(&src, &["add", "doc"])?;
    git(&src, &["commit", "-qm", "initial"])?;
    git(
        &parent,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            src.to_str().unwrap(),
            "module",
        ],
    )?;
    git(&parent, &["commit", "-qm", "add module"])?;
    let module = parent.join("module");
    fs::write(module.join("draft"), "working-only\n")?;
    let store = Store::new(profile.clone());
    store.add(&parent)?;
    let basic = profile.join("parent-only.link");
    let _basic = start(
        &profile,
        &parent,
        &basic,
        &profile.join("basic-mobile.link"),
    )?;
    let selected = profile.join("selected.link");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command
        .arg("--share-git")
        .arg(&parent)
        .arg("--share-git-submodule")
        .arg(&module);
    let _selected = start_command(
        &profile,
        &selected,
        &profile.join("selected-mobile.link"),
        command,
    )?;
    let get = |link: &Path| {
        inspect(
            Offer::read_file(link).unwrap(),
            RuntimeRequest::Git {
                worktree: parent.to_string_lossy().into(),
                operation: Op::Status { ignored: false },
            },
        )
    };
    let basic_rows = get(&basic).await?;
    assert!(
        basic_rows["result"]["entries"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let selection = get(&selected).await?;
    assert_eq!(
        selection["result"]["entries"],
        json!([{"path":"module","area":"unstaged","status":"modified","submodule":{"commitChanged":false,"trackedChanges":false,"untrackedChanges":true}}])
    );
    store.add(&module)?;
    let after = get(&selected).await?;
    assert!(after["result"]["entries"].as_array().unwrap().is_empty());
    Ok(())
}

#[tokio::test]
async fn only_negotiated_clients_receive_revert_conflict_operation() -> Result<()> {
    let tmp = tempdir()?;
    let repo = tmp.path().join("project");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-qb", "main"])?;
    git(&repo, &["config", "user.name", "Fixture"])?;
    git(&repo, &["config", "user.email", "qa@example.invalid"])?;
    for contents in ["first", "middle", "last"] {
        fs::write(repo.join("tracked"), contents)?;
        git(&repo, &["add", "tracked"])?;
        git(&repo, &["commit", "-qm", contents])?;
    }
    let result = Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["revert", "--no-edit", "HEAD~1"])
        .output()?;
    assert!(!result.status.success() && repo.join(".git/REVERT_HEAD").is_file());
    let profile = tmp.path().join("profile");
    Store::new(profile.clone()).add(&repo)?;
    let link = profile.join("runtime.link");
    let mobile = profile.join("mobile.link");
    let _host = start(&profile, &repo, &link, &mobile)?;
    for (caps, expected) in [
        (json!([]), "unknown"),
        (json!(["other"]), "unknown"),
        (
            json!([ruca_transport::catalog::GIT_REVERT_CONFLICT]),
            "revert",
        ),
    ] {
        let p = json!({"worktree":repo});
        let op = search_refs::wire_method(&link, caps.clone(), "git.conflictOperation", p.clone())
            .await?;
        assert_eq!(op["result"], expected);
        let status = search_refs::wire_method(&link, caps, "git.status", p).await?;
        assert_eq!(status["result"]["conflictOperation"], expected);
        assert_eq!(
            status["result"]["entries"][0]["conflictStatus"],
            "unresolved"
        );
    }
    Ok(())
}

#[tokio::test]
async fn commit_links_only_publish_the_granted_worktrees_direct_forge_origin() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let repo = tmp.path().join("repo");
    let linked = tmp.path().join("linked");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-q", "-b", "main"])?;
    git(
        &repo,
        &[
            "-c",
            "user.name=QA",
            "-c",
            "user.email=qa@localhost",
            "commit",
            "--allow-empty",
            "-m",
            "First",
        ],
    )?;
    let store = Store::new(profile.clone());
    let project = store.add(&repo)?;
    store.create_worktree(&project, "topic", Some(&linked))?;
    let sha = git(&repo, &["rev-parse", "HEAD"])?;
    let link = profile.join("runtime.link");
    let mobile = profile.join("mobile.link");
    let _host = start_with(&profile, &linked, &link, &mobile, &["--share-git-links"])?;
    let query = |tree: &Path, commit: &str| {
        inspect(
            Offer::read_file(&link).unwrap(),
            RuntimeRequest::Git {
                worktree: tree.to_str().unwrap().into(),
                operation: Op::RemoteCommitUrl {
                    sha: commit.to_owned(),
                },
            },
        )
    };
    let result = query(&linked, &sha).await?;
    assert_eq!(result["ok"], true, "{result}");
    assert!(result["result"].is_null());
    let included = tmp.path().join("other.config");
    fs::write(
        &included,
        "[remote \"origin\"]\n url = https://github.com/hidden/project.git\n",
    )?;
    git(
        &repo,
        &["config", "include.path", included.to_str().unwrap()],
    )?;
    assert!(query(&linked, &sha).await?["result"].is_null());
    git(
        &repo,
        &[
            "config",
            "remote.origin.url",
            "git+ssh://git@altssh.gitlab.com:443/engineering/one.git",
        ],
    )?;
    assert_eq!(
        query(&linked, &sha).await?["result"],
        format!("https://gitlab.com/engineering/one/-/commit/{sha}")
    );
    assert_eq!(
        query(&repo, &sha).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        query(&linked, "HEAD").await?["error"]["code"],
        "invalid_params"
    );
    let file = |relative: &str, line, end| {
        inspect(
            Offer::read_file(&link).unwrap(),
            RuntimeRequest::Git {
                worktree: linked.to_str().unwrap().into(),
                operation: Op::RemoteFileUrl {
                    path: relative.to_owned(),
                    line,
                    end,
                },
            },
        )
    };
    let fetch = "+refs/heads/*:refs/remotes/origin/*";
    git(&repo, &["config", "remote.origin.fetch", fetch])?;
    assert_eq!(
        file("src/a #한.rs", 2, Some(9)).await?["result"],
        "https://gitlab.com/engineering/one/-/blob/main/src/a%20%23%ED%95%9C.rs#L2-9"
    );
    git(&repo, &["update-ref", "refs/remotes/origin/topic", &sha])?;
    assert_eq!(
        file("a.rs", 3, Some(2)).await?["result"],
        format!("https://gitlab.com/engineering/one/-/blob/{sha}/a.rs#L3")
    );
    git(
        &repo,
        &[
            "config",
            "--add",
            "remote.origin.fetch",
            "^refs/heads/topic",
        ],
    )?;
    assert_eq!(
        file("a.rs", 3, None).await?["result"],
        "https://gitlab.com/engineering/one/-/blob/main/a.rs#L3"
    );
    git(
        &repo,
        &[
            "config",
            "remote.mirror.url",
            "git@bitbucket.org:team/repo.git",
        ],
    )?;
    git(
        &repo,
        &[
            "config",
            "remote.mirror.fetch",
            "+refs/heads/*:refs/qa/mirror/*",
        ],
    )?;
    git(&repo, &["update-ref", "refs/qa/mirror/topic", &sha])?;
    assert_eq!(
        file("src/a b.rs", 4, Some(6)).await?["result"],
        format!("https://bitbucket.org/team/repo/src/{sha}/src/a%20b.rs#a%20b.rs-4:6")
    );
    for invalid in [("../secret", 1), (".git/config", 2), ("doc", 0)] {
        assert_eq!(
            file(invalid.0, invalid.1, None).await?["error"]["code"],
            "invalid_params"
        );
    }
    let other = inspect(
        Offer::read_file(&link)?,
        RuntimeRequest::Git {
            worktree: linked.to_str().unwrap().into(),
            operation: Op::Branches,
        },
    )
    .await?;
    assert_eq!(other["error"]["code"], "permission_denied");
    git(
        &repo,
        &[
            "config",
            "--add",
            "remote.origin.url",
            "https://github.com/another/source.git",
        ],
    )?;
    assert_eq!(
        query(&linked, &sha).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[path = "git/branch_switch.rs"]
mod branch_switch;
