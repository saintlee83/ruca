//! Aborts and rebase steps over a real pairing. The host has no Git identity of its own, and its
//! editor fails, so a step that opened one would fail too.
use super::sequence::{Fixture, isolated};
use super::*;

const CHANGED: &str = "git_sequence_changed";
const LOCAL: &str = "git_sequence_local_required";

/// A `topic` whose two commits both conflict with `main`, stopped at the first.
fn rebase(action: &'static str, format: &str) -> Result<(Fixture, String)> {
    let mut f = Fixture::new("merge", format)?;
    f.git(&["merge", "--abort"])?;
    f.git(&["switch", "-qc", "topic", "main~1"])?;
    for text in ["one\n", "two\n"] {
        fs::write(f.repo.join("selected"), text)?;
        f.git(&["commit", "-qam", text.trim()])?;
    }
    let orig = f.git(&["rev-parse", "HEAD"])?;
    assert!(f.git(&["rebase", "main"]).is_err());
    f.branch = "topic";
    f.action = action;
    f.head = f.git(&["rev-parse", "HEAD"])?;
    f.source = f.git(&["rev-parse", "REBASE_HEAD"])?;
    Ok((f, orig))
}

async fn send(f: &Fixture, operation: Op) -> Result<Value> {
    inspect(
        Offer::read_file(&f.profile.join("runtime.link"))?,
        RuntimeRequest::Git {
            worktree: f.repo.to_str().unwrap().into(),
            operation,
        },
    )
    .await
}

fn abort(op: &str, run: Option<&str>) -> Op {
    let expected_run = run.map(str::to_owned);
    match op {
        "merge" => Op::AbortMerge { expected_run },
        "rebase" => Op::AbortRebase { expected_run },
        _ => Op::SequencerAbort {
            operation: op.into(),
            expected_run,
        },
    }
}

fn proceed(stop: &Value) -> Op {
    let get = |name: &str| stop[name].as_str().unwrap().to_owned();
    Op::ContinueRebase {
        head: get("head"),
        step: get("step"),
        incarnation: get("incarnation"),
    }
}

fn start_sharing(f: &Fixture) -> Result<Host> {
    let mut cmd = f.command();
    cmd.arg("--share-git").arg(&f.repo);
    start_command(
        &f.profile,
        &f.profile.join("runtime.link"),
        &f.profile.join("mobile.link"),
        cmd,
    )
}

#[tokio::test]
async fn abort_discards_only_the_reviewed_resolution_of_the_named_operation() -> Result<()> {
    for (op, action, format) in [
        ("merge", "abort-merge", "sha1"),
        ("cherry-pick", "abort-cherry-pick", "sha256"),
        ("revert", "abort-revert", "sha1"),
    ] {
        let mut f = Fixture::new(op, format)?;
        f.action = action;
        fs::write(f.repo.join("untracked"), "private\n")?;
        let conflicted = fs::read(f.repo.join("selected"))?;
        let _host = start_sharing(&f)?;
        for wrong in ["merge", "cherry-pick", "revert", "rebase"] {
            if wrong != op {
                let r = send(&f, abort(wrong, None)).await?;
                assert_eq!(r["error"]["code"], "permission_denied", "{r}");
            }
        }
        let r = send(&f, Op::InspectRebase).await?;
        assert_eq!(r["error"]["code"], "permission_denied", "{r}");

        // A resolution written after the owner's review must survive.
        fs::write(f.repo.join("selected"), "resolved since\n")?;
        let r = send(&f, abort(op, None)).await?;
        assert_eq!(r["error"]["code"], CHANGED, "{r}");
        f.git(&["add", "selected"])?;
        let r = send(&f, abort(op, None)).await?;
        assert_eq!(r["error"]["code"], CHANGED, "{r}");
        assert_eq!(fs::read(f.repo.join("selected"))?, b"resolved since\n");
        f.git(&["checkout", "-m", "--", "selected"])?;
        fs::write(f.repo.join("selected"), &conflicted)?;

        let r = send(&f, abort(op, Some("MERGE_HEAD:1:1"))).await?;
        assert_eq!(r["error"]["code"], CHANGED, "{r}");
        assert!(f.admin(f.marker).exists());

        let status = send(&f, Op::Status { ignored: false }).await?;
        let run = status["result"]["operationRunIdentity"]
            .as_str()
            .unwrap_or_else(|| panic!("{status}"))
            .to_owned();
        for _ in 0..2 {
            let r = send(&f, abort(op, Some(&run))).await?;
            assert_eq!(r["result"], json!({"ok":true}), "{r}");
        }
        assert_eq!(f.git(&["rev-parse", "main"])?, f.head);
        assert_eq!(f.git(&["status", "--porcelain"])?, "?? untracked");
        assert_eq!(fs::read(f.repo.join("selected"))?, b"ours\n");
        assert_eq!(fs::read(f.repo.join("untracked"))?, b"private\n");
        assert!(!f.admin(f.marker).exists());

        // The same operation started again is a run nobody approved.
        assert!(f.git(&[op, "--no-edit", &f.source]).is_err());
        let r = send(&f, abort(op, None)).await?;
        assert_eq!(r["error"]["code"], CHANGED, "{r}");
        assert!(f.admin(f.marker).exists());
    }
    Ok(())
}

#[tokio::test]
async fn abort_with_nothing_in_progress_changes_nothing() -> Result<()> {
    let mut f = Fixture::new("merge", "sha1")?;
    f.action = "abort-merge";
    let host = f.start()?;
    f.git(&["merge", "--abort"])?;
    fs::write(f.repo.join("other"), "local edit\n")?;
    let r = send(&f, abort("merge", None)).await?;
    assert_eq!(r["error"]["code"], CHANGED, "{r}");
    assert_eq!(fs::read(f.repo.join("other"))?, b"local edit\n");
    drop(host);

    let (f, _) = rebase("abort-rebase", "sha1")?;
    let _host = f.start()?;
    f.git(&["rebase", "--abort"])?;
    fs::write(f.repo.join("other"), "local edit\n")?;
    let r = send(&f, abort("rebase", None)).await?;
    assert_eq!(r["error"]["code"], CHANGED, "{r}");
    assert_eq!(fs::read(f.repo.join("other"))?, b"local edit\n");
    Ok(())
}

#[tokio::test]
async fn recovery_needs_its_own_approval_and_the_operation_it_names() -> Result<()> {
    let (mut f, _) = rebase("abort-merge", "sha1")?;
    assert!(f.start().is_err());
    f.action = "abort-rebase";
    std::mem::swap(&mut f.head, &mut f.source);
    assert!(f.start().is_err());
    std::mem::swap(&mut f.head, &mut f.source);

    let mut read = isolated(env!("CARGO_BIN_EXE_ruca-host"), f.temp.path());
    read.arg("--share-git").arg(&f.repo);
    let link = f.profile.join("runtime.link");
    let _host = start_command(&f.profile, &link, &f.profile.join("read.mobile"), read)?;
    for op in [
        abort("merge", None),
        abort("rebase", None),
        abort("revert", None),
        Op::InspectRebase,
    ] {
        let error = send(&f, op).await.unwrap_err().to_string();
        assert!(error.contains("Host did not approve"), "{error}");
    }
    assert!(f.admin("rebase-merge").exists());
    Ok(())
}

#[tokio::test]
async fn abort_rebase_restores_the_branch_unless_that_would_lose_other_work() -> Result<()> {
    let (f, orig) = rebase("abort-rebase", "sha256")?;
    let _host = f.start()?;
    let tip = f.git(&["rev-parse", "main"])?;
    f.git(&["update-ref", "refs/heads/topic", &tip])?;
    let r = send(&f, abort("rebase", None)).await?;
    assert_eq!(r["error"]["code"], CHANGED, "{r}");
    assert_eq!(f.git(&["rev-parse", "topic"])?, tip);
    f.git(&["update-ref", "refs/heads/topic", &orig])?;

    fs::write(f.repo.join("other"), "edited while stopped\n")?;
    let r = send(&f, abort("rebase", None)).await?;
    assert_eq!(r["error"]["code"], CHANGED, "{r}");
    fs::write(f.repo.join("other"), "unrelated\n")?;

    let r = send(&f, abort("rebase", Some("rebase-merge:1:1"))).await?;
    assert_eq!(r["error"]["code"], CHANGED, "{r}");
    for _ in 0..2 {
        let r = send(&f, abort("rebase", None)).await?;
        assert_eq!(r["result"], json!({"ok":true}), "{r}");
    }
    assert_eq!(f.git(&["symbolic-ref", "HEAD"])?, "refs/heads/topic");
    assert_eq!(f.git(&["rev-parse", "HEAD"])?, orig);
    assert_eq!(f.git(&["status", "--porcelain"])?, "");
    assert_eq!(fs::read(f.repo.join("selected"))?, b"two\n");
    Ok(())
}

#[tokio::test]
async fn abort_rebase_keeps_an_ignored_file_the_old_branch_would_replace() -> Result<()> {
    let mut f = Fixture::new("merge", "sha1")?;
    f.git(&["merge", "--abort"])?;
    f.git(&["switch", "-qc", "topic", "main~1"])?;
    fs::write(f.repo.join("selected"), "one\n")?;
    f.git(&["commit", "-qam", "one"])?;
    fs::write(f.repo.join("later"), "tracked\n")?;
    f.git(&["add", "later"])?;
    f.git(&["commit", "-qm", "later"])?;
    assert!(f.git(&["rebase", "main"]).is_err());
    fs::write(f.admin("info-exclude"), "later\n")?;
    let exclude = f.admin("info-exclude");
    f.git(&["config", "core.excludesFile", exclude.to_str().unwrap()])?;
    fs::write(f.repo.join("later"), "private\n")?;
    f.branch = "topic";
    f.head = f.git(&["rev-parse", "HEAD"])?;
    f.source = f.git(&["rev-parse", "REBASE_HEAD"])?;
    f.action = "abort-rebase";
    let host = f.start()?;
    let r = send(&f, abort("rebase", None)).await?;
    assert_eq!(r["error"]["code"], LOCAL, "{r}");
    drop(host);
    for link in ["runtime.link", "mobile.link"] {
        fs::remove_file(f.profile.join(link))?;
    }

    f.action = "continue-rebase";
    f.resolve()?;
    let _host = f.start()?;
    let stop = send(&f, Op::InspectRebase).await?["result"]["stop"].clone();
    let r = send(&f, proceed(&stop)).await?;
    assert_eq!(r["error"]["code"], LOCAL, "{r}");
    assert_eq!(fs::read(f.repo.join("later"))?, b"private\n");
    assert_eq!(f.git(&["rev-parse", "HEAD"])?, f.head);
    Ok(())
}

#[tokio::test]
async fn continue_rebase_reports_each_stop_and_never_skips_one() -> Result<()> {
    let (f, orig) = rebase("continue-rebase", "sha1")?;
    let _host = f.start()?;
    let r = send(&f, abort("rebase", None)).await?;
    assert_eq!(r["error"]["code"], "permission_denied", "{r}");

    let first = send(&f, Op::InspectRebase).await?["result"].clone();
    assert_eq!(first["outcome"], "inspected", "{first}");
    assert_eq!(first["branch"], "topic");
    assert_eq!(first["stop"]["step"], "1");
    assert_eq!(first["stop"]["head"], f.head.as_str());

    let r = send(&f, proceed(&first["stop"])).await?["result"].clone();
    assert_eq!(r["outcome"], "failed", "{r}");
    assert!(r["message"].as_str().unwrap().contains("Resolve"), "{r}");
    assert_eq!(r["stop"], first["stop"]);
    assert!(!f.git(&["ls-files", "-u"])?.is_empty());

    f.resolve()?;
    let mut wrong = first["stop"].clone();
    wrong["step"] = "2".into();
    let r = send(&f, proceed(&wrong)).await?["result"].clone();
    assert_eq!(r["outcome"], "stale", "{r}");
    assert_eq!(f.git(&["rev-parse", "HEAD"])?, f.head);

    let second = send(&f, proceed(&first["stop"])).await?["result"].clone();
    assert_eq!(second["outcome"], "conflicted", "{second}");
    assert_eq!(second["stop"]["step"], "2");
    assert_eq!(f.git(&["log", "-1", "--format=%s %cn"])?, "one Owner");

    // A repeated request names the stop it was shown, so it cannot advance the next one.
    let r = send(&f, proceed(&first["stop"])).await?["result"].clone();
    assert_eq!(r["outcome"], "stale", "{r}");
    assert_eq!(r["stop"], second["stop"]);
    assert_eq!(f.git(&["rev-parse", "topic"])?, orig);

    fs::write(f.repo.join("selected"), "second resolution\n")?;
    f.git(&["add", "selected"])?;
    let r = send(&f, proceed(&second["stop"])).await?;
    let done = json!({"outcome":"completed","branch":"topic"});
    assert_eq!(r["result"], done, "{r}");
    assert_eq!(f.git(&["symbolic-ref", "HEAD"])?, "refs/heads/topic");
    assert_eq!(f.git(&["log", "-3", "--format=%s"])?, "two\none\nours");
    assert_eq!(f.git(&["status", "--porcelain"])?, "");

    for op in [Op::InspectRebase, proceed(&second["stop"])] {
        let r = send(&f, op).await?["result"].clone();
        assert_eq!(r, json!({"outcome":"not_rebasing"}));
    }
    Ok(())
}

#[tokio::test]
async fn continue_rebase_runs_no_command_hook_or_other_rebase() -> Result<()> {
    let (f, _) = rebase("continue-rebase", "sha1")?;
    f.resolve()?;
    let _host = f.start()?;
    let stop = send(&f, Op::InspectRebase).await?["result"]["stop"].clone();
    let ran = f.temp.path().join("ran");

    let todo = f.admin("rebase-merge/git-rebase-todo");
    let saved = fs::read_to_string(&todo)?;
    fs::write(&todo, format!("exec touch '{}'\n{saved}", ran.display()))?;
    let r = send(&f, proceed(&stop)).await?;
    assert_eq!(r["error"]["code"], LOCAL, "{r}");
    fs::write(&todo, saved)?;

    fs::create_dir_all(f.admin("hooks"))?;
    let hook = f.admin("hooks/post-rewrite");
    fs::write(&hook, format!("#!/bin/sh\ntouch '{}'\n", ran.display()))?;
    assert!(send(&f, proceed(&stop)).await?["error"].is_object());
    fs::remove_file(hook)?;

    f.git(&["config", "merge.custom.driver", "false"])?;
    fs::write(f.repo.join(".gitattributes"), "selected merge=custom\n")?;
    let r = send(&f, proceed(&stop)).await?;
    assert_eq!(r["error"]["code"], LOCAL, "{r}");
    fs::remove_file(f.repo.join(".gitattributes"))?;
    assert!(!ran.exists());
    assert_eq!(f.git(&["rev-parse", "HEAD"])?, f.head);

    f.git(&["rebase", "--abort"])?;
    assert!(f.git(&["rebase", "main"]).is_err());
    let r = send(&f, proceed(&stop)).await?;
    assert_eq!(r["error"]["code"], CHANGED, "{r}");
    assert!(f.admin("rebase-merge").exists());
    Ok(())
}
