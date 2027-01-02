use anyhow::Result;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ruca_remote::{MobileProfile, Offer, Query, inspect};
use ruca_workspace::{ProjectKind, Store};
use serde_json::Value;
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
fn start(
    home: &Path,
    addr: &str,
    runtime: &Path,
    mobile: Option<&Path>,
    share: bool,
    grants: &[(&str, &Path)],
) -> Result<Host> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    if share {
        command.arg("--share-activity");
    }
    start_command(command, home, addr, runtime, mobile, grants)
}

fn start_command(
    mut command: Command,
    home: &Path,
    addr: &str,
    runtime: &Path,
    mobile: Option<&Path>,
    grants: &[(&str, &Path)],
) -> Result<Host> {
    command
        .env("RUCA_HOME", home)
        .args(["--listen", addr, "--identity-file"])
        .arg(home.join("host.db"))
        .arg("--pairing-file")
        .arg(runtime);
    for (flag, path) in grants {
        command.arg(flag).arg(path);
    }
    if let Some(mobile) = mobile {
        command.arg("--mobile-pairing-file").arg(mobile);
    }
    let mut host = Host(command.stdout(Stdio::null()).spawn()?);
    // A host that exits fails at once. Only a slow runner waits this long.
    let until = Instant::now() + Duration::from_secs(60);
    while !(runtime.is_file() && mobile.is_none_or(Path::is_file)) {
        anyhow::ensure!(
            host.0.try_wait()?.is_none() && Instant::now() < until,
            "Host failed to publish links"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(host)
}

#[tokio::test]
async fn pair_read_restart_revoke() -> Result<()> {
    let temp = tempdir()?;
    let home = temp.path();
    let folder = tempdir()?;
    Store::new(home.to_owned()).add_as(folder.path(), ProjectKind::Folder)?;
    let runtime = home.join("runtime.link");
    let mobile = home.join("mobile.link");
    let host = start(home, "127.0.0.1:0", &runtime, Some(&mobile), false, &[])?;
    let link = fs::read_to_string(&runtime)?;
    let wire: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD.decode(link.trim().strip_prefix("ruca://pair?code=").unwrap())?,
    )?;
    let addr = wire["endpoint"]
        .as_str()
        .unwrap()
        .strip_prefix("ws://")
        .unwrap();
    let status = inspect(Offer::read(link.as_bytes())?, Query::Status).await?;
    assert_eq!(status["result"]["deviceScope"], "runtime");
    let projects = inspect(Offer::read(link.as_bytes())?, Query::Repositories).await?;
    assert_eq!(
        projects["result"]["repos"][0]["path"],
        ruca_workspace::canonical_path(folder.path())?
            .to_str()
            .unwrap()
    );
    let repository = &projects["result"]["repos"][0];
    let query = |request| {
        let offer = Offer::read(link.as_bytes()).unwrap();
        inspect(offer, request)
    };
    use ruca_remote::RuntimeRequest;
    let show = query(RuntimeRequest::Repository {
        selector: format!("id:{}", repository["id"].as_str().unwrap()),
    })
    .await?;
    assert_eq!(show["result"]["repo"], *repository);
    let logical = query(RuntimeRequest::Projects).await?;
    let setup = query(RuntimeRequest::ProjectSetups).await?;
    assert_eq!(
        logical["result"]["projects"][0]["sourceRepoIds"][0],
        repository["id"]
    );
    assert_eq!(
        setup["result"]["setups"][0]["projectId"],
        logical["result"]["projects"][0]["id"]
    );
    let row = query(RuntimeRequest::Worktree {
        selector: format!("path:{}", repository["path"].as_str().unwrap()),
    })
    .await?;
    assert_eq!(row["result"]["worktree"]["repoId"], repository["id"]);
    assert_eq!(
        query(RuntimeRequest::Worktree {
            selector: "id:missing".into()
        })
        .await?["error"]["code"],
        "selector_not_found"
    );
    assert_eq!(
        query(RuntimeRequest::GitAvailable).await?["result"]["available"],
        true
    );
    let parent = home.join("new-projects");
    Store::new(home.into()).set_default_create_parent(Some(parent.clone()))?;
    assert_eq!(
        query(RuntimeRequest::DefaultCreateParent).await?["result"],
        serde_json::json!({"parentPath":parent})
    );
    assert!(!parent.exists());
    let invite = fs::read_to_string(mobile)?;
    let pending = MobileProfile::prepare(&invite)?;
    let paired = pending.finish().await?;
    let profile = serde_json::to_string(&paired)?;
    let mobile_status = paired.inspect(Query::Status).await?;
    assert_eq!(
        paired.inspect(Query::Activity).await?["error"]["code"],
        "permission_denied"
    );
    let id = mobile_status["result"]["pairedDeviceId"].as_str().unwrap();
    assert_eq!(mobile_status["result"]["deviceScope"], "mobile");
    assert!(MobileProfile::prepare(&invite)?.finish().await.is_err());
    let interrupted: MobileProfile = serde_json::from_str(&serde_json::to_string(&pending)?)?;
    let recovered = interrupted.finish().await?;
    assert_eq!(
        recovered.inspect(Query::Worktrees).await?["result"]["totalCount"],
        1
    );
    drop(host);

    let new_runtime = home.join("next.link");
    let _host = start(home, addr, &new_runtime, None, true, &[])?;
    let chats = ruca_sessions::Store::at(home)?.chats()?;
    chats.create(folder.path(), ruca_sessions::chat::Provider::Codex)?;
    chats.create(home, ruca_sessions::chat::Provider::Claude)?;
    // Only an exact workspace root is shared. A child is not a second
    // spelling of that root, even if its parent is registered.
    let child = folder.path().join("unregistered-child");
    fs::create_dir(&child)?;
    chats.create(&child, ruca_sessions::chat::Provider::Gemini)?;
    let paired: MobileProfile = serde_json::from_str(&profile)?;
    let activity = paired.inspect(Query::Activity).await?;
    assert_eq!(activity["result"]["totalCount"], 1);
    let row = &activity["result"]["items"][0];
    assert_eq!(row["displayName"], "codex");
    assert_eq!(row["path"], repository["path"]);
    assert!(row.get("title").is_none() && row.get("prompt").is_none());
    assert_eq!(
        paired.inspect(Query::Status).await?["result"]["runtimeId"],
        status["result"]["runtimeId"]
    );
    assert!(
        inspect(Offer::read(link.as_bytes())?, Query::Status)
            .await
            .is_err()
    );
    let revoked = Command::new(env!("CARGO_BIN_EXE_ruca-host"))
        .arg("--identity-file")
        .arg(home.join("host.db"))
        .args(["revoke", id])
        .status()?;
    assert!(revoked.success());
    assert!(paired.inspect(Query::Status).await.is_err());
    Ok(())
}

#[tokio::test]
async fn runtime_file_grants_are_bounded_scoped_and_rechecked() -> Result<()> {
    use ruca_remote::{FileOperation, RuntimeRequest};
    use serde_json::json;
    let temp = tempdir()?;
    let home = temp.path().join("profile");
    let repo = temp.path().join("repo");
    let linked = repo.join("nested-worktree");
    let outside = temp.path().join("private");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&repo)?;
    fs::create_dir_all(&outside)?;
    fs::write(outside.join("secret"), "private content")?;
    for argv in [
        vec!["init", "-q"],
        vec![
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "base",
        ],
    ] {
        assert!(
            Command::new("git")
                .args(argv)
                .current_dir(&repo)
                .status()?
                .success()
        );
    }
    let store = Store::new(home.clone());
    let project = store.add(&repo)?;
    let other = store.add_as(&outside, ProjectKind::Folder)?;
    let worktree = store.create_worktree(&project, "topic", Some(&linked))?;
    let text = "소스 코드\n";
    for name in ["a10.txt", "a2.txt", "a02.txt"] {
        fs::write(worktree.path.join(name), text)?;
    }
    fs::write(worktree.path.join("binary"), b"data\0bin")?;
    let long = format!("{}가", "a".repeat(512 * 1024 - 1));
    fs::write(worktree.path.join("large"), &long)?;
    fs::create_dir(worktree.path.join("folder"))?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, worktree.path.join("alias"))?;
        std::os::unix::fs::symlink(outside.join("secret"), worktree.path.join("file-alias"))?;
    }
    let query = |token: String, operation, tree: String, path: &str| {
        let req = RuntimeRequest::File {
            operation,
            worktree: tree,
            relative_path: path.into(),
        };
        async move { inspect(Offer::read(token.as_bytes())?, req).await }
    };
    let selector = worktree.path.to_str().unwrap().to_owned();
    let no_file_link = home.join("no-files.link");
    let host = start(&home, "127.0.0.1:0", &no_file_link, None, false, &[])?;
    let token = fs::read_to_string(no_file_link)?;
    assert_eq!(
        query(token, FileOperation::Read, selector.clone(), "a2.txt").await?["error"]["code"],
        "permission_denied"
    );
    drop(host);

    let link_path = home.join("files.link");
    let mobile_path = home.join("mobile.link");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link_path,
        Some(&mobile_path),
        false,
        &[("--share-files", &repo), ("--share-files", &linked)],
    )?;
    let token = fs::read_to_string(link_path)?;
    let catalog = inspect(Offer::read(token.as_bytes())?, Query::Worktrees).await?;
    let rows = catalog["result"]["worktrees"].as_array().unwrap();
    let id = rows.iter().find(|row| row["path"] == selector).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let request = |op, path: &str| query(token.clone(), op, format!("id:{id}"), path);
    let page = request(
        FileOperation::ReadDir {
            limit: Some(1),
            after: None,
        },
        "",
    )
    .await?;
    assert_eq!(
        page["result"]["entries"],
        json!([{"name":"folder","isDirectory":true,"isSymlink":false}])
    );
    assert_eq!(page["result"]["hasMore"], true);
    let next = request(
        FileOperation::ReadDir {
            limit: Some(3),
            after: Some(("folder".into(), true)),
        },
        "",
    )
    .await?;
    assert_eq!(
        next["result"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["a02.txt", "a2.txt", "a10.txt"]
    );
    fs::write(worktree.path.join("header.PdF"), b"%PDF-1.5")?;
    fs::write(worktree.path.join(".pdf"), b"plain hidden text")?;
    let read = request(FileOperation::Read, "a2.txt").await?;
    assert_eq!(
        read["result"],
        json!({"worktree":id,"relativePath":"a2.txt","byteLength":text.len(),"truncated":false,"content":text})
    );
    let stat = request(FileOperation::Stat, "a2.txt").await?;
    assert_eq!(stat["result"]["size"], text.len());
    assert!(stat["result"]["mtime"].is_number());
    assert!(stat["result"]["ctime"].is_number());
    let directory = request(FileOperation::Stat, "folder").await?;
    assert_eq!(directory["result"]["isDirectory"], true);
    assert!(directory["result"]["ctime"].is_number());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::metadata(worktree.path.join("a2.txt"))?;
        let expected = meta.ctime() as f64 * 1000.0 + meta.ctime_nsec() as f64 / 1_000_000.0;
        assert_eq!(stat["result"]["ctime"].as_f64(), Some(expected));
    }
    let big = request(FileOperation::Read, "large").await?;
    assert_eq!(big["result"]["truncated"], true);
    assert_eq!(
        big["result"]["content"].as_str().unwrap().len(),
        512 * 1024 - 1
    );
    assert_eq!(
        request(FileOperation::Read, "binary").await?["error"]["code"],
        "binary_file"
    );
    assert_eq!(
        request(FileOperation::Read, "header.PdF").await?["error"]["code"],
        "binary_file"
    );
    assert_eq!(
        request(FileOperation::Read, ".pdf").await?["result"]["content"],
        "plain hidden text"
    );
    for path in [
        "../private/secret",
        "/outside",
        "C:\\other",
        "a2.txt:stream",
        ".git",
    ] {
        assert_eq!(request(FileOperation::Read, path).await?["ok"], false);
    }
    #[cfg(unix)]
    for path in ["alias/secret", "file-alias"] {
        assert_eq!(request(FileOperation::Read, path).await?["ok"], false);
    }
    assert_eq!(
        query(
            token.clone(),
            FileOperation::Read,
            other.path.to_str().unwrap().into(),
            "secret"
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    // The wire link scope is a client hint. The host derives permissions from the authenticated credential.
    let mobile = fs::read_to_string(mobile_path)?;
    let mut wire: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD.decode(mobile.trim().strip_prefix("ruca://pair?code=").unwrap())?,
    )?;
    wire["scope"] = json!("runtime");
    let fake_runtime = format!(
        "ruca://pair?code={}",
        URL_SAFE_NO_PAD.encode(wire.to_string())
    );
    assert_eq!(
        query(fake_runtime, FileOperation::Read, id.clone(), "a2.txt").await?["error"]["code"],
        "permission_denied"
    );
    let change = |expected: &str, content: &str| FileOperation::WriteIfUnchanged {
        content: content.into(),
        expected_signature: expected.into(),
    };
    assert_eq!(
        request(change("old", "unauthorized"), "a2.txt").await?["error"]["code"],
        "permission_denied"
    );
    let edit_link = home.join("edit.link");
    let edit_mobile = home.join("edit-mobile.link");
    let _editor = start(
        &home,
        "127.0.0.1:0",
        &edit_link,
        Some(&edit_mobile),
        false,
        &[
            ("--edit-files", &repo),
            ("--edit-files", &linked),
            ("--create-files", &linked),
            ("--share-files", &outside),
        ],
    )?;
    let edits = fs::read_to_string(edit_link)?;
    let edit = |op, name: &str| query(edits.clone(), op, selector.clone(), name);
    let src = worktree.path.join("doc");
    fs::write(&src, "기본😀\r\n")?;
    let sig = "20dc224f-961116d5-6"; // upstream JavaScript UTF-16 hash
    assert_eq!(
        edit(FileOperation::Read, "doc").await?["result"]["diskSignature"],
        sig
    );
    assert_eq!(
        edit(change(sig, "기본😀\r\n"), "doc").await?["result"],
        json!({"ok":true,"unchanged":true})
    );
    let (left, right) = tokio::try_join!(
        edit(change(sig, "첫 번째"), "doc"),
        edit(change(sig, "두 번째"), "doc")
    )?;
    let mut outcomes = [left["result"].clone(), right["result"].clone()];
    outcomes.sort_by_key(|r| r["ok"] == true);
    assert_eq!(
        outcomes,
        [
            json!({"ok":false,"diskConflict":"changed"}),
            json!({"ok":true})
        ]
    );
    let result = edit(FileOperation::Read, "doc").await?["result"].clone();
    let saved = fs::read_to_string(&src)?;
    assert!(matches!(saved.as_str(), "첫 번째" | "두 번째"));
    assert_eq!(result["content"], saved);
    assert_eq!(
        edit(change(sig, "late"), "doc").await?["result"]["diskConflict"],
        "changed"
    );
    fs::write(&src, "written by another local editor")?;
    assert_eq!(
        edit(
            change(result["diskSignature"].as_str().unwrap(), "late"),
            "doc"
        )
        .await?["result"]["diskConflict"],
        "changed"
    );
    assert_eq!(
        edit(change(sig, "new"), "missing").await?["result"]["diskConflict"],
        "missing"
    );
    assert!(!worktree.path.join("missing").exists());
    for path in [
        ".git",
        "../other",
        "doc:stream",
        "folder/../doc",
        "CON.txt",
        "git~1/config",
    ] {
        assert_eq!(edit(change(sig, "new"), path).await?["ok"], false);
    }
    fs::create_dir_all(worktree.path.join("custom-admin/objects"))?;
    fs::write(worktree.path.join("custom-admin/HEAD"), "sensitive")?;
    assert_eq!(
        edit(change(sig, "new"), "custom-admin/HEAD").await?["error"]["code"],
        "permission_denied"
    );
    #[cfg(unix)]
    for path in ["alias/secret", "file-alias"] {
        assert_eq!(edit(change(sig, "new"), path).await?["ok"], false);
    }
    fs::create_dir(worktree.path.join("nested-checkout"))?;
    fs::write(
        worktree.path.join("nested-checkout/.git"),
        "gitdir: ../foreign-admin",
    )?;
    fs::write(worktree.path.join("nested-checkout/doc"), "기본😀\r\n")?;
    assert_eq!(
        edit(change(sig, "new"), "nested-checkout/doc").await?["error"]["code"],
        "permission_denied"
    );
    let outside_file = outside.join("alias-target.txt");
    fs::write(&outside_file, "기본😀\r\n")?;
    fs::hard_link(&outside_file, worktree.path.join("target-link.txt"))?;
    assert_eq!(
        edit(change(sig, "new"), "target-link.txt").await?["ok"],
        false
    );
    assert_eq!(fs::read_to_string(&outside_file)?, "기본😀\r\n");
    let path = outside.to_str().unwrap().to_owned();
    assert_eq!(
        query(edits.clone(), change(sig, "new"), path, "secret").await?["error"]["code"],
        "permission_denied"
    );
    let mut forged: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD.decode(
            fs::read_to_string(edit_mobile)?
                .trim()
                .strip_prefix("ruca://pair?code=")
                .unwrap(),
        )?,
    )?;
    forged["scope"] = "runtime".into();
    let link = format!(
        "ruca://pair?code={}",
        URL_SAFE_NO_PAD.encode(forged.to_string())
    );
    assert_eq!(
        query(link, change(sig, "new"), selector.clone(), "doc").await?["error"]["code"],
        "permission_denied"
    );
    store.set_archived(&project, &linked, true)?;
    assert_eq!(
        edit(FileOperation::CreateFile, "archived-create").await?["error"]["code"],
        "permission_denied"
    );
    assert!(!linked.join("archived-create").exists());
    assert_eq!(
        edit(change(sig, "new"), "doc").await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        query(
            edits.clone(),
            change(sig, "new"),
            project.path.to_str().unwrap().into(),
            "nested-worktree/doc"
        )
        .await?["error"]["code"],
        "permission_denied"
    );

    assert_eq!(
        request(FileOperation::Read, "a2.txt").await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        query(
            token.clone(),
            FileOperation::Read,
            project.path.to_str().unwrap().into(),
            "nested-worktree/a2.txt"
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    store.set_archived(&project, &linked, false)?;
    assert_eq!(request(FileOperation::Read, "a2.txt").await?["ok"], true);
    store.remove(&project.path)?;
    assert_eq!(
        request(FileOperation::Stat, "a2.txt").await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

// The integration-test binary can act as the real detached worker on a clean cargo test run.
#[cfg(unix)]
#[test]
fn __orca_session_worker_v1() {
    ruca_sessions::run_worker_if_requested();
}

#[cfg(unix)]
#[tokio::test]
async fn paired_terminal_output_is_scoped_and_cursor_reads_only_completed_lines() -> Result<()> {
    use ruca_remote::RuntimeRequest;
    use serde_json::json;
    let temp = tempdir()?;
    let home = temp.path().join("profile");
    fs::create_dir(&home)?;
    let project = temp.path().join("work");
    let private = temp.path().join("other");
    fs::create_dir(&project)?;
    fs::create_dir(&private)?;
    let catalog = Store::new(home.clone());
    catalog.add_as(&project, ProjectKind::Folder)?;
    catalog.add_as(&private, ProjectKind::Folder)?;
    let sessions = ruca_sessions::Store::at(&home)?;
    let worker = std::env::current_exe()?;
    let visible = sessions.start(
        &project,
        &[
            "/bin/sh".into(),
            "-c".into(),
            "printf 'one\\n\\033[32m두 번째\\033[0m\\npartial'".into(),
        ],
        &worker,
    )?;
    let hidden = sessions.start(
        &private,
        &["/bin/sh".into(), "-c".into(), "printf private-only".into()],
        &worker,
    )?;
    let end = Instant::now() + Duration::from_secs(10);
    while visible.info()?.state != ruca_sessions::State::Exited {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(15));
    }
    let previous = home.join("files-only.link");
    let host = start(
        &home,
        "127.0.0.1:0",
        &previous,
        None,
        true,
        &[("--share-files", &project)],
    )?;
    let list = || RuntimeRequest::Terminals {
        worktree: None,
        limit: None,
        preview: false,
    };
    let status = |id: ruca_sessions::Uuid| RuntimeRequest::TerminalShow {
        terminal: id.to_string(),
    };
    let denied = inspect(Offer::read_file(&previous)?, status(visible.id())).await?;
    assert_eq!(denied["error"]["code"], "permission_denied");
    drop(host);
    let link = home.join("term.link");
    let mobile = home.join("mobile-term.link");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[("--share-terminals", &project)],
    )?;
    let query = |q| inspect(Offer::read_file(&link).unwrap(), q);
    let listing = query(list()).await?;
    assert_eq!(listing["result"]["totalCount"], 1);
    let row = &listing["result"]["terminals"][0];
    assert_eq!(row["handle"], visible.id().to_string());
    assert_eq!(row["writable"], false);
    assert!(row.get("preview").is_none());
    let shown = query(status(visible.id())).await?;
    assert_eq!(
        shown["result"]["terminal"]["exitCause"],
        json!({"kind":"exited","exitCode":0})
    );
    let hidden = query(status(hidden.id())).await?;
    let absent = query(status(ruca_sessions::Uuid::new_v4())).await?;
    assert_eq!(hidden["error"], absent["error"]);
    assert_eq!(hidden["error"]["code"], "permission_denied");
    let read = |cursor, limit, screen| RuntimeRequest::TerminalRead {
        terminal: visible.id().to_string(),
        cursor,
        limit,
        screen,
    };
    let page = query(read(Some(0), Some(1), false)).await?;
    assert_eq!(page["result"]["terminal"]["tail"], json!(["one"]));
    assert_eq!(page["result"]["terminal"]["nextCursor"], "1");
    assert_eq!(page["result"]["terminal"]["limited"], true);
    let page = query(read(Some(1), None, false)).await?;
    assert_eq!(page["result"]["terminal"]["tail"], json!(["두 번째"]));
    assert_eq!(page["result"]["terminal"]["nextCursor"], "2");
    let tail = query(read(None, None, false)).await?;
    assert_eq!(
        tail["result"]["terminal"]["tail"],
        json!(["one", "두 번째", "partial"])
    );
    let frame = query(read(None, None, true)).await?;
    assert_eq!(frame["result"]["terminal"]["source"], "screen");
    assert!(
        frame["result"]["terminal"]["tail"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s == "partial")
    );
    let mut wire: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD.decode(
            fs::read_to_string(mobile)?
                .trim()
                .strip_prefix("ruca://pair?code=")
                .unwrap(),
        )?,
    )?;
    wire["scope"] = json!("runtime");
    let forged = format!(
        "ruca://pair?code={}",
        URL_SAFE_NO_PAD.encode(wire.to_string())
    );
    assert_eq!(
        inspect(Offer::read(forged.as_bytes())?, read(None, None, false)).await?["error"]["code"],
        "permission_denied"
    );
    // A compacted journal starts partway through a line. Old cursors resume on the first whole line.
    let db = rusqlite::Connection::open(
        home.join("sessions")
            .join(visible.id().to_string())
            .join("session.sqlite3"),
    )?;
    db.execute_batch("DELETE FROM output; UPDATE journal_cursor SET completed=0")?;
    let partial = vec![b'x'; 50_000];
    db.execute("INSERT INTO output(end,data) VALUES(50000,?)", [&partial])?;
    let long = query(read(None, None, false)).await?;
    let window = &long["result"]["terminal"];
    assert_eq!(window["truncated"], true);
    assert_eq!(window["limited"], true);
    assert_eq!(window["nextCursor"], "0");
    assert_eq!(window["tail"][0].as_str().unwrap().len(), 32 * 1024);
    db.execute_batch("DELETE FROM output; UPDATE journal_cursor SET completed=100")?;
    db.execute(
        "INSERT INTO output(end,data) VALUES(6000000,?)",
        [b"suffix\nkept\npartial".as_slice()],
    )?;
    let retained = query(read(Some(0), Some(1), false)).await?;
    let window = &retained["result"]["terminal"];
    assert_eq!(window["oldestCursor"], "99");
    assert_eq!(window["nextCursor"], "100");
    assert_eq!(window["truncated"], true);
    assert_eq!(window["tail"], json!(["kept"]));
    db.execute("DROP TABLE journal_cursor", [])?;
    let legacy = query(read(None, None, false)).await?;
    assert_eq!(
        legacy["result"]["terminal"]["tail"],
        json!(["kept", "partial"])
    );
    assert!(legacy["result"]["terminal"]["nextCursor"].is_null());
    assert_eq!(
        query(read(Some(0), None, false)).await?["error"]["code"],
        "cursor_unavailable"
    );
    catalog.remove(&project)?;
    assert_eq!(
        query(status(visible.id())).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn paired_control_is_bound_to_the_original_live_pty_and_replays_once() -> Result<()> {
    use ruca_remote::{RuntimeRequest, TerminalControl};
    use ruca_sessions::Uuid;
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let repo = tmp.path().join("repo");
    let work = tmp.path().join("agent-work");
    fs::create_dir(&home)?;
    fs::create_dir(&repo)?;
    for args in [
        vec!["init", "-q"],
        vec![
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@invalid",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "base",
        ],
    ] {
        anyhow::ensure!(
            Command::new("git")
                .current_dir(&repo)
                .args(args)
                .status()?
                .success()
        );
    }
    let store = Store::new(home.clone());
    let project = store.add_as(&repo, ProjectKind::Git)?;
    store.create_worktree(&project, "test-control", Some(&work))?;
    let sessions = ruca_sessions::Store::at(&home)?;
    let worker = std::env::current_exe()?;
    let args=["/bin/sh".into(),"-c".into(),r#"stty -echo; printf 'READY\n'; while IFS= read -r line; do printf 'line=<%s> size=<%s>\n' "$line" "$(stty size)"; done"#.into()];
    let live = sessions.start(&work, &args, &worker)?;
    let private = sessions.start(&repo, &args, &worker)?;
    struct Cleanup<'a>(&'a ruca_sessions::Session);
    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            let _ = self.0.stop();
        }
    }
    let _cleanup = (Cleanup(&live), Cleanup(&private));
    let wait = |needle: &str| -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(8);
        while !String::from_utf8_lossy(&live.transcript()?).contains(needle) {
            anyhow::ensure!(Instant::now() < deadline, "missing {needle}");
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    };
    wait("READY")?;
    let send = |terminal: Uuid, text: &str, id: Uuid| RuntimeRequest::TerminalControl {
        terminal: terminal.to_string(),
        request_id: Some(id),
        action: TerminalControl::Send {
            text: Some(text.into()),
            enter: true,
            interrupt: false,
        },
    };
    let resize =
        |client: &str, size: Option<(u16, u16)>, id: Uuid| RuntimeRequest::TerminalControl {
            terminal: live.id().to_string(),
            request_id: Some(id),
            action: TerminalControl::Resize {
                client: client.into(),
                size,
            },
        };
    let show = || RuntimeRequest::TerminalShow {
        terminal: live.id().to_string(),
    };
    let ro = home.join("readonly");
    let host = start(
        &home,
        "127.0.0.1:0",
        &ro,
        None,
        false,
        &[("--share-terminals", &work)],
    )?;
    assert_eq!(
        inspect(
            Offer::read_file(&ro)?,
            send(live.id(), "deny", Uuid::new_v4())
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    let mut read_peer = peer::Peer::open(&ro).await?;
    let reset = "terminal.resetInputModes";
    assert_eq!(
        read_peer
            .call(reset, serde_json::json!({"terminal":live.id()}))
            .await?["error"]["code"],
        "permission_denied"
    );
    let ref_for = |id: Uuid| format!("v1-{}", id.simple());
    let scrollback = |reference: String| RuntimeRequest::TerminalScrollback {
        worktree: work.to_str().unwrap().into(),
        reference,
    };
    let scroll = inspect(Offer::read_file(&ro)?, scrollback(ref_for(live.id()))).await?;
    assert!(
        scroll["result"]["buffer"]
            .as_str()
            .unwrap()
            .contains("READY")
    );
    assert_eq!(
        inspect(Offer::read_file(&ro)?, scrollback(ref_for(private.id()))).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        inspect(Offer::read_file(&ro)?, scrollback("../unknown".into())).await?["error"]["code"],
        "invalid_params"
    );
    drop(host);
    let link = home.join("control");
    let mobile = home.join("mobile");
    let host = start(
        &home,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[("--control-terminals", &work)],
    )?;
    let query = |op| inspect(Offer::read_file(&link).unwrap(), op);
    assert_eq!(query(show()).await?["result"]["terminal"]["writable"], true);
    assert_eq!(
        query(show()).await?["result"]["terminal"]["scrollbackRef"],
        ref_for(live.id())
    );
    let reset_id = Uuid::new_v4();
    let reset = || RuntimeRequest::TerminalControl {
        terminal: live.id().to_string(),
        request_id: Some(reset_id),
        action: TerminalControl::ResetInputModes,
    };
    assert_eq!(query(reset()).await?["result"]["reset"]["requested"], true);
    let deadline = Instant::now() + Duration::from_secs(5);
    while live.screen()?.reset_at.is_none() {
        anyhow::ensure!(Instant::now() < deadline, "reset not observed");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(query(reset()).await?["result"]["reset"]["requested"], true);
    assert_eq!(
        query(send(live.id(), "must not be typed", reset_id)).await?["error"]["code"],
        "request_conflict"
    );
    let mut wire: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD.decode(
            fs::read_to_string(&mobile)?
                .trim()
                .strip_prefix("ruca://pair?code=")
                .unwrap(),
        )?,
    )?;
    wire["scope"] = "runtime".into();
    let disguised = format!(
        "ruca://pair?code={}",
        URL_SAFE_NO_PAD.encode(wire.to_string())
    );
    assert_eq!(
        inspect(
            Offer::read(disguised.as_bytes())?,
            send(live.id(), "deny mobile", Uuid::new_v4())
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    let denied = query(send(private.id(), "deny foreign", Uuid::new_v4())).await?;
    assert_eq!(
        denied["error"],
        query(send(Uuid::new_v4(), "unknown", Uuid::new_v4())).await?["error"]
    );
    let fit = Uuid::new_v4();
    let framed = query(resize("client", Some((37, 100)), fit)).await?;
    assert_eq!(framed["result"]["terminal"]["previousRows"], 24);
    assert_eq!(framed["result"]["terminal"]["previousCols"], 80);
    assert_eq!(
        query(resize("another", None, Uuid::new_v4())).await?["error"]["code"],
        "permission_denied"
    );
    let key = Uuid::new_v4();
    let (a, b) = tokio::join!(
        query(send(live.id(), "literal $HOME; 안녕", key)),
        query(send(live.id(), "literal $HOME; 안녕", key))
    );
    assert_eq!(a?["result"], b?["result"]);
    wait("line=<literal $HOME; 안녕> size=<37 100>")?;
    assert_eq!(
        query(send(live.id(), "conflict", key)).await?["error"]["code"],
        "request_conflict"
    );
    let restored = query(resize("client", None, Uuid::new_v4())).await?;
    assert_eq!(restored["result"]["terminal"]["mode"], "desktop-fit");
    // Replay of the old resize receipt must not undo the restore.
    assert_eq!(
        query(resize("client", Some((37, 100)), fit)).await?["result"],
        framed["result"]
    );
    assert_eq!(
        query(send(live.id(), "restored", Uuid::new_v4())).await?["ok"],
        true
    );
    wait("line=<restored> size=<24 80>")?;
    assert_eq!(
        String::from_utf8_lossy(&live.transcript()?)
            .matches("line=<literal")
            .count(),
        1
    );
    store.set_archived(&project, &work, true)?;
    assert_eq!(
        query(send(live.id(), "deny archived", key)).await?["error"]["code"],
        "permission_denied"
    );
    store.set_archived(&project, &work, false)?;
    drop(host);
    let next = home.join("restarted");
    let host = start(
        &home,
        "127.0.0.1:0",
        &next,
        None,
        false,
        &[("--control-terminals", &work)],
    )?;
    assert_eq!(
        inspect(
            Offer::read_file(&next)?,
            send(live.id(), "literal $HOME; 안녕", key)
        )
        .await?["ok"],
        true
    );
    let moved = tmp.path().join("moved");
    fs::rename(&work, &moved)?;
    fs::create_dir(&work)?;
    assert_eq!(
        inspect(
            Offer::read_file(&next)?,
            send(live.id(), "deny replaced", Uuid::new_v4())
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    drop(host);
    // A new host grant to a fresh folder at the same path cannot reach the moved process.
    store.remove(&project.path)?;
    store.add_as(&work, ProjectKind::Folder)?;
    let fresh = home.join("fresh");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &fresh,
        None,
        false,
        &[("--control-terminals", &work)],
    )?;
    assert_eq!(
        inspect(Offer::read_file(&fresh)?, show()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        inspect(
            Offer::read_file(&fresh)?,
            send(live.id(), "foreign after restart", Uuid::new_v4())
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn live_terminal_sends_one_snapshot_deltas_and_end_and_rechecks_the_grant() -> Result<()> {
    use ruca_remote::terminal_follow::{Route, follow};
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let root = tmp.path().join("work");
    fs::create_dir(&home)?;
    fs::create_dir(&root)?;
    let store = Store::new(home.clone());
    store.add_as(&root, ProjectKind::Folder)?;
    let sessions = ruca_sessions::Store::at(&home)?;
    let worker = std::env::current_exe()?;
    let start_session = || {
        sessions.start(&root,&["/bin/sh".into(),"-c".into(),
        "stty -echo; printf 'initial-only\\n'; IFS= read -r line; printf '두번째:%s\\n' \"$line\"".into()],&worker)
    };
    let mut terminal = start_session()?;
    let wait_ready = |s: &ruca_sessions::Session| -> Result<()> {
        let end = Instant::now() + Duration::from_secs(6);
        while !String::from_utf8_lossy(&s.screen()?.bytes).contains("initial-only") {
            anyhow::ensure!(Instant::now() < end, "PTY never published its first screen");
            std::thread::sleep(Duration::from_millis(15));
        }
        Ok(())
    };
    wait_ready(&terminal)?;
    let pairing = home.join("runtime.link");
    let mobile = home.join("mobile.link");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &pairing,
        Some(&mobile),
        false,
        &[("--share-terminals", &root)],
    )?;
    let mut stages = Vec::new();
    let mut chunks = String::new();
    let id = terminal.id();
    tokio::time::timeout(
        Duration::from_secs(10),
        follow(Offer::read_file(&pairing)?, Route::Direct, id, |event| {
            let kind = event["type"].as_str().unwrap();
            stages.push(kind.to_owned());
            match kind {
                "scrollback" => {
                    assert!(
                        event["lines"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|v| v == "initial-only")
                    );
                    terminal.send(b"the result\n")?;
                }
                "data" => chunks.push_str(event["chunk"].as_str().unwrap()),
                "end" => (),
                _ => anyhow::bail!("unexpected terminal event"),
            }
            Ok(())
        }),
    )
    .await??;
    assert_eq!(stages.first().unwrap(), "scrollback");
    assert_eq!(stages.last().unwrap(), "end");
    assert!(!chunks.contains("initial-only"));
    assert_eq!(chunks.matches("두번째:the result").count(), 1);
    // A byte cursor may bisect a multibyte character; the retained journal is authoritative.
    let (_, journal) = terminal.output_between(0, i64::MAX as u64)?;
    let offset = journal
        .windows("두".len())
        .position(|w| w == "두".as_bytes())
        .unwrap()
        + 1;
    let mut raw = Vec::new();
    let mut kinds = Vec::new();
    ruca_remote::terminal_follow::follow_from(
        Offer::read_file(&pairing)?,
        Route::Direct,
        id,
        0,
        Some(offset as u64),
        |event| {
            kinds.push(event["type"].as_str().unwrap().to_owned());
            if event["type"] == "bytes" {
                raw.extend(
                    base64::engine::general_purpose::STANDARD
                        .decode(event["base64"].as_str().unwrap())?,
                );
            }
            Ok(())
        },
    )
    .await?;
    assert_eq!(kinds.first().unwrap(), "cursor");
    assert_eq!(kinds.last().unwrap(), "end");
    assert_eq!(raw, journal[offset..]);
    let ahead = ruca_remote::terminal_follow::follow_from(
        Offer::read_file(&pairing)?,
        Route::Direct,
        id,
        0,
        Some(journal.len() as u64 + 1),
        |_| anyhow::bail!("Unexpected out-of-range cursor"),
    )
    .await
    .unwrap_err();
    assert!(ahead.to_string().contains("cursor_ahead"));
    // Reproduce the worker's retention operation on this exited fixture.
    let db = rusqlite::Connection::open(
        home.join("sessions")
            .join(id.to_string())
            .join("session.sqlite3"),
    )?;
    assert!(
        db.execute(
            "DELETE FROM output WHERE end < (SELECT max(end) FROM output)",
            []
        )? > 0
    );
    drop(db);
    let expired = ruca_remote::terminal_follow::follow_from(
        Offer::read_file(&pairing)?,
        Route::Direct,
        id,
        0,
        Some(0),
        |_| anyhow::bail!("Unexpected output for expired cursor"),
    )
    .await
    .unwrap_err();
    assert!(expired.to_string().contains("cursor_expired"));
    // The invitation's scope hint may be edited; the host checks the actual credential.
    let mobile = fs::read_to_string(mobile)?;
    let mut hint: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD.decode(mobile.trim().strip_prefix("ruca://pair?code=").unwrap())?,
    )?;
    hint["scope"] = "runtime".into();
    let denied = follow(
        Offer::read(URL_SAFE_NO_PAD.encode(hint.to_string()).as_bytes())?,
        Route::Direct,
        id,
        |_| anyhow::bail!("Unexpected mobile output"),
    )
    .await
    .unwrap_err();
    assert!(denied.to_string().contains("permission_denied"), "{denied}");
    let another = start_session()?;
    wait_ready(&another)?;
    let archived = root.with_file_name("moved");
    let closed = tokio::time::timeout(
        Duration::from_secs(6),
        follow(
            Offer::read_file(&pairing)?,
            Route::Direct,
            another.id(),
            |event| {
                assert_eq!(event["type"], "scrollback");
                fs::rename(&root, &archived)?;
                fs::create_dir(&root)?;
                Ok(())
            },
        ),
    )
    .await?
    .unwrap_err();
    another.stop()?;
    assert!(closed.to_string().contains("permission_denied"), "{closed}");
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn terminal_unsubscribe_uses_the_request_and_connection_that_owns_the_stream() -> Result<()> {
    use peer::Peer;
    use serde_json::json;
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let root = tmp.path().join("work");
    fs::create_dir(&home)?;
    fs::create_dir(&root)?;
    Store::new(home.clone()).add_as(&root, ProjectKind::Folder)?;
    let terminal = ruca_sessions::Store::at(&home)?.start(
        &root,
        &["/bin/sh".into(), "-c".into(), "IFS= read -r line".into()],
        &std::env::current_exe()?,
    )?;
    let id = terminal.id().to_string();
    let link = home.join("runtime.link");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[("--share-terminals", &root)],
    )?;
    let mut owner = Peer::open(&link).await?;
    let mut other = Peer::open(&link).await?;
    let p = json!({"terminal":id});
    owner.send("first", "terminal.subscribe", p.clone()).await?;
    assert_eq!(owner.recv().await?["result"]["type"], "scrollback");
    let cancel = |key| json!({"subscriptionId":id,"requestId":key});
    other
        .send("foreign", "terminal.unsubscribe", cancel("first"))
        .await?;
    assert_eq!(other.recv().await?["result"]["unsubscribed"], true);
    owner.send("second", "terminal.subscribe", p).await?;
    let old = owner.recv().await?;
    assert_eq!(old["id"], "first");
    assert_eq!(old["result"]["type"], "end");
    assert_eq!(owner.recv().await?["result"]["type"], "scrollback");
    owner
        .send("stale", "terminal.unsubscribe", cancel("first"))
        .await?;
    assert_eq!(owner.recv().await?["id"], "stale");
    owner.send("catalog", "repo.list", json!({})).await?;
    assert_eq!(owner.recv().await?["ok"], true);
    owner
        .send("cancel", "terminal.unsubscribe", cancel("second"))
        .await?;
    let end = owner.recv().await?;
    assert_eq!(end["id"], "second");
    assert_eq!(end["result"]["type"], "end");
    let ack = owner.recv().await?;
    assert_eq!(ack["id"], "cancel");
    assert_eq!(ack["result"]["unsubscribed"], true);
    terminal.stop()?;
    Ok(())
}

#[tokio::test]
async fn exclusive_creation_requires_its_own_active_grant_and_preserves_existing_paths()
-> Result<()> {
    use ruca_remote::{FileOperation as F, RuntimeRequest};
    use serde_json::json;
    let temp = tempdir()?;
    let profile = temp.path().join("profile");
    let root = temp.path().join("workspace");
    let read_only = temp.path().join("read-only");
    let edit_only = temp.path().join("edit-only");
    let nested = root.join("other-project");
    for p in [&profile, &nested, &read_only, &edit_only] {
        fs::create_dir_all(p)?;
    }
    let store = Store::new(profile.clone());
    for p in [&root, &nested, &read_only, &edit_only] {
        store.add_as(p, ProjectKind::Folder)?;
    }
    let bad_link = root.join("unsafe.link");
    assert!(
        start(
            &profile,
            "127.0.0.1:0",
            &bad_link,
            None,
            false,
            &[("--create-files", &root)]
        )
        .is_err()
    );
    assert!(!bad_link.exists());
    let link = profile.join("runtime.link");
    let secrets = temp.path().join("credentials");
    fs::create_dir(&secrets)?;
    let mobile = secrets.join("mobile.link");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[
            ("--create-files", &root),
            ("--edit-files", &edit_only),
            ("--share-files", &read_only),
        ],
    )?;
    let request = |link: &Path, root: &Path, rel: &str, operation: F| {
        let request = RuntimeRequest::File {
            worktree: root.to_str().unwrap().to_owned(),
            relative_path: rel.into(),
            operation,
        };
        inspect(Offer::read_file(link).unwrap(), request)
    };
    let create = |rel: &str, operation| request(&link, &root, rel, operation);
    let status = inspect(Offer::read_file(&link)?, Query::Status).await?;
    assert!(
        status["result"]["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("files.create.v1"))
    );
    assert_eq!(create("missing/child", F::CreateDir).await?["ok"], false);
    assert_eq!(
        create("missing/child", F::CreateDirNoClobber).await?["ok"],
        false
    );
    assert!(!root.join("missing").exists());
    assert_eq!(
        create("book/build", F::CreateFile).await?["result"],
        json!({"ok":true})
    );
    assert_eq!(fs::read(root.join("book/build"))?, b"");
    assert_eq!(
        create("book/build", F::Read).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        create(
            "book/build",
            F::WriteIfUnchanged {
                content: "replacement".into(),
                expected_signature: "none".into()
            }
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    for p in [&edit_only, &read_only, &nested] {
        assert_eq!(
            request(&link, p, "foreign", F::CreateFile).await?["error"]["code"],
            "permission_denied"
        );
        assert!(!p.join("foreign").exists());
    }
    let mut wire: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD.decode(
            fs::read_to_string(&mobile)?
                .trim()
                .strip_prefix("ruca://pair?code=")
                .unwrap(),
        )?,
    )?;
    wire["scope"] = json!("runtime");
    fs::write(&mobile, URL_SAFE_NO_PAD.encode(wire.to_string()))?;
    assert_eq!(
        request(&mobile, &root, "mobile.txt", F::CreateFile).await?["error"]["code"],
        "permission_denied"
    );
    assert!(!root.join("mobile.txt").exists());

    assert_eq!(
        create("book/docs", F::CreateDir).await?["result"],
        json!({"ok":true})
    );
    assert_eq!(
        create("book/docs/sub", F::CreateDirNoClobber).await?["result"],
        json!({"ok":true})
    );
    for op in [F::CreateDir, F::CreateDirNoClobber, F::CreateFile] {
        assert_eq!(
            create("book/docs", op).await?["error"]["code"],
            "already_exists"
        );
    }
    let name = "new/tree/Notebook.IPYNB";
    let (a, b) = tokio::join!(create(name, F::CreateFile), create(name, F::CreateFile));
    let (a, b) = (a?, b?);
    assert_ne!(a["ok"], b["ok"]);
    let failed = if a["ok"] == false { a } else { b };
    assert_eq!(failed["error"]["code"], "already_exists");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(root.join("book/build"))?.permissions().mode() & 0o777,
            fs::metadata(root.join(name))?.permissions().mode() & 0o777
        );
    }
    let template = fs::read_to_string(root.join(name))?;
    assert!(template.ends_with('\n'));
    assert_eq!(
        serde_json::from_str::<Value>(&template)?,
        json!({
            "cells":[{"cell_type":"code","id":"cell-1","metadata":{},"execution_count":null,"outputs":[],"source":[]}],
            "metadata":{},"nbformat":4,"nbformat_minor":5
        })
    );
    fs::write(root.join(name), "keep my work")?;
    assert_eq!(
        create(name, F::CreateFile).await?["error"]["code"],
        "already_exists"
    );
    assert_eq!(fs::read_to_string(root.join(name))?, "keep my work");
    for path in [
        "../escape",
        ".git/hooks/x",
        "other-project/dir/x",
        "NUL.txt",
        "stream:private",
        "CON/child",
        "GIT~1/config",
    ] {
        assert_eq!(create(path, F::CreateFile).await?["ok"], false, "{path}");
    }
    fs::create_dir_all(root.join("hidden-db/objects"))?;
    fs::write(root.join("hidden-db/HEAD"), "ref: refs/heads/main")?;
    assert_eq!(
        create("hidden-db/deep/config", F::CreateFile).await?["error"]["code"],
        "permission_denied"
    );
    assert!(!root.join("hidden-db/deep").exists());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&edit_only, root.join("alias"))?;
        assert_eq!(create("alias/no/escape", F::CreateFile).await?["ok"], false);
        assert!(!edit_only.join("no").exists());
        assert_eq!(create("alias", F::CreateFile).await?["ok"], false);
    }
    #[cfg(unix)]
    {
        fs::rename(&secrets, root.join("relocated-credentials"))?;
        assert_eq!(
            create("relocated-credentials/other.link", F::CreateFile).await?["error"]["code"],
            "permission_denied"
        );
        let moved = temp.path().join("moved-workspace");
        fs::rename(&root, &moved)?;
        std::os::unix::fs::symlink(&moved, &root)?;
        assert_eq!(
            create("through-replaced-root", F::CreateFile).await?["error"]["code"],
            "permission_denied"
        );
        assert!(!moved.join("through-replaced-root").exists());
        fs::remove_file(&root)?;
        fs::rename(&moved, &root)?;
    }
    store.remove(&root)?;
    assert_eq!(
        create("after-removal", F::CreateFile).await?["error"]["code"],
        "permission_denied"
    );
    assert!(!root.join("after-removal").exists());
    Ok(())
}

#[test]
fn a_closed_standard_output_ends_a_command_without_a_message() -> Result<()> {
    let tmp = tempdir()?;
    let (reader, writer) = std::io::pipe()?;
    drop(reader);
    let out = Command::new(env!("CARGO_BIN_EXE_ruca-host"))
        .env("RUCA_HOME", tmp.path().join("profile"))
        .arg("--identity-file")
        .arg(tmp.path().join("host.db"))
        .arg("relay-identity")
        .stdout(writer)
        .stderr(Stdio::piped())
        .output()?;
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
    assert_eq!(out.status.code(), Some(141));
    Ok(())
}

#[path = "paired/chat_image.rs"]
mod chat_image;
#[cfg(unix)]
#[path = "paired/directory_links.rs"]
mod directory_links;
#[path = "paired/explorer_preview.rs"]
mod explorer_preview;

#[path = "paired/linked_reads.rs"]
mod linked_reads;

#[path = "paired/directory_pages.rs"]
mod directory_pages;
#[path = "paired/doc_preview.rs"]
mod doc_preview;
#[path = "paired/file_inspection.rs"]
mod file_inspection;
#[cfg(unix)]
#[path = "paired/github_accounts.rs"]
mod github_accounts;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[path = "paired/port_page.rs"]
mod port_page;
#[path = "paired/ports.rs"]
mod ports;

#[path = "paired/mobile_artifacts.rs"]
mod mobile_artifacts;

#[path = "paired/published_artifacts.rs"]
mod published_artifacts;

#[path = "paired/clipboard.rs"]
mod clipboard;
#[path = "paired/drafts.rs"]
mod drafts;
#[path = "paired/fetch.rs"]
mod fetch;
#[path = "paired/observations.rs"]
mod observations;
#[path = "paired/preflight.rs"]
mod preflight;
#[path = "paired/schedules.rs"]
mod schedules;
#[path = "paired/skills.rs"]
mod skills;

#[path = "paired/activity_marks.rs"]
mod activity_marks;
#[path = "paired/agent_chat.rs"]
mod agent_chat;
#[path = "paired/agent_delivery.rs"]
mod agent_delivery;
#[cfg(unix)]
#[path = "paired/auto_name.rs"]
mod auto_name;
#[path = "paired/catalog_edits.rs"]
mod catalog_edits;
#[path = "paired/chat_history_usage.rs"]
mod chat_history_usage;
#[path = "paired/host_paths.rs"]
mod host_paths;
#[path = "paired/mcp_servers.rs"]
mod mcp_servers;
#[path = "paired/orchestration.rs"]
mod orchestration;
#[path = "paired/restart_impact.rs"]
mod restart_impact;
#[path = "paired/run_mail.rs"]
mod run_mail;
#[path = "paired/run_worker.rs"]
mod run_worker;
#[cfg(unix)]
#[path = "paired/terminal_mux.rs"]
mod terminal_mux;
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[path = "paired/terminal_pane.rs"]
mod terminal_pane;
#[path = "paired/terminal_recovery.rs"]
mod terminal_recovery;
#[cfg(unix)]
#[path = "paired/workspace_sleep.rs"]
mod workspace_sleep;
#[path = "paired/workspace_space.rs"]
mod workspace_space;

#[cfg(unix)]
#[path = "paired/terminal_stop_set.rs"]
mod terminal_stop_set;

#[path = "paired/terminal_policy.rs"]
mod terminal_policy;

#[path = "paired/bots.rs"]
mod bots;
#[path = "paired/user_webhooks.rs"]
mod user_webhooks;
#[path = "paired/worktree_metadata.rs"]
mod worktree_metadata;

#[cfg(unix)]
#[path = "paired/active_terminal.rs"]
mod active_terminal;
#[cfg(unix)]
#[path = "paired/terminal_files.rs"]
mod terminal_files;

#[cfg(unix)]
#[path = "paired/approved_terminal.rs"]
mod approved_terminal;
#[cfg(unix)]
#[path = "paired/legacy_restore.rs"]
mod legacy_restore;

#[cfg(unix)]
#[path = "paired/terminal_reconnect.rs"]
mod terminal_reconnect;

#[path = "paired/introductions.rs"]
mod introductions;

#[path = "paired/host_targets.rs"]
mod host_targets;

#[path = "paired/session_titles.rs"]
mod session_titles;

#[path = "paired/browser_review.rs"]
mod browser_review;
#[path = "paired/chat_attachments.rs"]
mod chat_attachments;
#[path = "paired/clone_target.rs"]
mod clone_target;
#[path = "paired/nested_projects.rs"]
mod nested_projects;
#[path = "paired/peer.rs"]
mod peer;
#[path = "paired/project_groups.rs"]
mod project_groups;
#[path = "paired/repo_add.rs"]
mod repo_add;
#[path = "paired/repo_create.rs"]
mod repo_create;

#[tokio::test]
async fn local_branch_switch_keeps_device_and_other_target_kinds_outside_the_grant() -> Result<()> {
    use ruca_transport::offer::ParsedOffer;
    use serde_json::json;
    let d = tempdir()?;
    let root = d.path().join("repo");
    let home = d.path().join("profile");
    fs::create_dir_all(&root)?;
    anyhow::ensure!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .status()?
            .success()
    );
    Store::new(home.clone()).add(&root)?;
    let link = home.join("runtime");
    let phone = home.join("phone");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        Some(&phone),
        false,
        &[("--switch-git-branches", &root)],
    )?;
    let mut device = peer::Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(&phone)?, "mobile")?,
        false,
    )
    .await?;
    let mut runtime = peer::Peer::open(&link).await?;
    let target = |kind| json!({"worktree":root,"target":{"kind":kind,"name":"other"}});
    assert_eq!(
        device.call("git.switchBranch", target("local")).await?["error"]["code"],
        "permission_denied"
    );
    for kind in ["new", "remote"] {
        assert_eq!(
            runtime.call("git.switchBranch", target(kind)).await?["error"]["code"],
            "invalid_params"
        );
    }
    assert_eq!(
        runtime
            .call(
                "git.createBranch",
                json!({"worktree":root,"name":"new","startPoint":"HEAD"})
            )
            .await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[path = "paired/resumable_upload.rs"]
mod resumable_upload;

#[path = "paired/upload.rs"]
mod upload;

#[path = "paired/file_transfer.rs"]
mod file_transfer;

#[cfg(unix)]
#[tokio::test]
async fn exact_stop_only_terminates_the_expected_shared_pty_and_keeps_history() -> Result<()> {
    use ruca_remote::RuntimeRequest;
    use ruca_sessions::State;
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let root = tmp.path().join("work");
    fs::create_dir(&home)?;
    fs::create_dir(&root)?;
    let workspace = Store::new(home.clone());
    workspace.add_as(&root, ProjectKind::Folder)?;
    let sessions = ruca_sessions::Store::at(&home)?;
    let worker = std::env::current_exe()?;
    let launch = |cwd: &Path| {
        sessions.start(
            cwd,
            &[
                "/bin/sh".into(),
                "-c".into(),
                "echo ready; exec sleep 45".into(),
            ],
            &worker,
        )
    };
    let (first, second, other) = (launch(&root)?, launch(&root)?, launch(tmp.path())?);
    struct Cleanup<'a>([&'a ruca_sessions::Session; 3]);
    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            for session in self.0 {
                let _ = session.stop();
            }
        }
    }
    let _cleanup = Cleanup([&first, &second, &other]);
    let stop = |terminal, target_only| RuntimeRequest::TerminalStopExact {
        worktree: root.to_str().unwrap().into(),
        terminal,
        target_only,
    };
    let old = home.join("control.link");
    let old_host = start(
        &home,
        "127.0.0.1:0",
        &old,
        None,
        false,
        &[("--control-terminals", &root)],
    )?;
    assert_eq!(
        inspect(Offer::read_file(&old)?, stop(first.id(), true)).await?["error"]["code"],
        "permission_denied"
    );
    drop(old_host);
    let link = home.join("stop.link");
    let mobile = home.join("mobile.link");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[("--stop-terminals", &root)],
    )?;
    // The host binds scope to the authenticated credential, even if the link is relabeled.
    let mut wire: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD.decode(
            fs::read_to_string(&mobile)?
                .trim()
                .strip_prefix("ruca://pair?code=")
                .unwrap(),
        )?,
    )?;
    wire["scope"] = "runtime".into();
    let relabeled = format!(
        "ruca://pair?code={}",
        URL_SAFE_NO_PAD.encode(wire.to_string())
    );
    assert_eq!(
        inspect(Offer::read(relabeled.as_bytes())?, stop(first.id(), true)).await?["error"]["code"],
        "permission_denied"
    );
    let query = |op| inspect(Offer::read_file(&link).unwrap(), op);
    assert_eq!(
        query(stop(first.id(), false)).await?["error"]["code"],
        "terminal_stop_pty_set_mismatch"
    );
    assert_eq!(
        query(stop(other.id(), true)).await?["error"]["code"],
        "terminal_stop_pty_set_mismatch"
    );
    assert_eq!(first.info()?.state, State::Running);
    let partial = query(stop(first.id(), true)).await?;
    assert_eq!(partial["result"]["postStopVerified"], true);
    assert_eq!(
        partial["result"]["remainingLivePtyIds"],
        serde_json::json!([second.id()])
    );
    assert_eq!(first.info()?.state, State::Stopped);
    assert!(String::from_utf8_lossy(&first.transcript()?).contains("ready"));
    assert_eq!(
        query(stop(first.id(), true)).await?["error"]["code"],
        "terminal_stop_pty_set_mismatch"
    );
    let last = query(stop(second.id(), false)).await?;
    assert_eq!(
        last["result"]["stoppedPtyIds"],
        serde_json::json!([second.id()])
    );
    assert_eq!(last["result"]["postStopVerified"], true);
    assert_eq!(other.info()?.state, State::Running);
    Ok(())
}
#[path = "paired/folder_relink.rs"]
mod folder_relink;

#[path = "paired/folder_workspaces.rs"]
mod folder_workspaces;

#[tokio::test]
async fn jira_host_flags_bind_the_selected_account_and_the_exact_issue_list_before_serving()
-> Result<()> {
    use ruca_remote::{
        jira_stream::{self, Read},
        terminal_follow::Route,
    };
    let temp = tempdir()?;
    let home = temp.path();
    let runtime = home.join("runtime");
    let site = "https://fixture.atlassian.net";
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command
        .current_dir(home)
        .env("JIRA_SITE", site)
        .env("JIRA_EMAIL", "host@example.invalid")
        .env("JIRA_API_TOKEN", "test-pinned-account-token")
        .env_remove("JIRA_CLOUD_ID")
        .args(["--share-jira-site", site, "--share-jira-issue", "ENG-42"]);
    let host = start_command(command, home, "127.0.0.1:0", &runtime, None, &[])?;
    let offer = || Offer::read_file(&runtime);
    let status = inspect(offer()?, Query::Status).await?;
    assert!(
        status["result"]["capabilities"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("jira.issueReadStream.v1"))
    );
    for (tenant, key) in [("https://wrong.atlassian.net", "ENG-42"), (site, "ENG-43")] {
        let err = jira_stream::read(offer()?, Route::Direct, tenant, key, Read::Issue, |_| {
            anyhow::bail!("unexpected Jira payload")
        })
        .await
        .unwrap_err();
        assert!(err.to_string().contains("permission_denied"));
        assert!(!err.to_string().contains("test-pinned-account-token"));
    }
    drop(host);
    Ok(())
}
#[path = "paired/file_watch.rs"]
mod file_watch;

#[tokio::test]
async fn automatic_work_shares_the_operator_pause_and_clears_it_once() -> Result<()> {
    use ruca_remote::RuntimeRequest::{AutomaticWorkResume, AutomaticWorkStatus};
    let temp = tempdir()?;
    let home = temp.path();
    let run = |name: &str, flag: Option<&str>| -> Result<_> {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        if let Some(flag) = flag {
            cmd.arg(flag);
        }
        let link = home.join(format!("{name}.link"));
        let mobile = home.join(format!("{name}.mobile"));
        Ok((
            start_command(cmd, home, "127.0.0.1:0", &link, Some(&mobile), &[])?,
            link,
            mobile,
        ))
    };
    let (_closed, denied, _) = run("closed", None)?;
    let (_observer, read, _) = run("read", Some("--share-automatic-work"))?;
    let (_admin, control, mobile) = run("admin", Some("--allow-resume-automatic-work"))?;
    let chats = ruca_sessions::Store::at(home)?.chats()?;
    let since = chats.scheduler_pause(Some(true))?.unwrap();
    assert_eq!(
        inspect(Offer::read_file(&denied)?, AutomaticWorkStatus).await?["error"]["code"],
        "permission_denied"
    );
    let state = inspect(Offer::read_file(&read)?, AutomaticWorkStatus).await?;
    let paused = serde_json::json!({"kind":"paused","reason":"operator","since":since});
    assert_eq!(state["result"]["automaticWork"]["mode"], paused);
    assert_eq!(state["result"]["automaticWork"]["admission"], "enforce");
    assert_eq!(
        inspect(Offer::read_file(&read)?, AutomaticWorkResume).await?["error"]["code"],
        "permission_denied"
    );
    let invitation = fs::read_to_string(mobile)?;
    let mut hint: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD.decode(invitation.trim().strip_prefix("ruca://pair?code=").unwrap())?,
    )?;
    hint["scope"] = "runtime".into();
    let forged = format!(
        "ruca://pair?code={}",
        URL_SAFE_NO_PAD.encode(hint.to_string())
    );
    assert_eq!(
        inspect(Offer::read(forged.as_bytes())?, AutomaticWorkResume).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(chats.scheduler_pause(None)?, Some(since));
    let (a, b) = tokio::try_join!(
        inspect(Offer::read_file(&control)?, AutomaticWorkResume),
        inspect(Offer::read_file(&control)?, AutomaticWorkResume)
    )?;
    let receipts = [&a["result"]["automaticWork"], &b["result"]["automaticWork"]];
    assert!(receipts.iter().all(|r| r["mode"]["kind"] == "normal"));
    assert_eq!(
        receipts.iter().filter(|r| r["cleared"] == paused).count(),
        1
    );
    assert_eq!(
        receipts.iter().filter(|r| r["cleared"].is_null()).count(),
        1
    );
    assert_eq!(chats.scheduler_pause(None)?, None);
    Ok(())
}

#[path = "paired/ssh_add.rs"]
mod ssh_add;

#[path = "paired/linear_context.rs"]
mod linear_context;

#[path = "paired/worktree_ps.rs"]
mod worktree_ps;

#[path = "paired/ssh_move.rs"]
mod ssh_move;

#[path = "paired/history_usage.rs"]
mod history_usage;

#[path = "paired/staged_edits.rs"]
mod staged_edits;

#[path = "paired/restore_file.rs"]
mod restore_file;

#[tokio::test]
async fn browse_server_dir_lists_an_unregistered_granted_root() -> Result<()> {
    use peer::Peer;
    use serde_json::json;
    let home = tempdir()?;
    let dir = tempdir()?;
    let root = ruca_workspace::canonical_path(dir.path())?;
    fs::create_dir(root.join("src"))?;
    fs::create_dir(root.join(".git"))?;
    fs::write(root.join("note10"), "private bytes")?;
    fs::write(root.join("note2"), "private bytes")?;
    let link = home.path().join("browse.link");
    let phone = home.path().join("phone.link");
    let host = start(
        home.path(),
        "127.0.0.1:0",
        &link,
        Some(&phone),
        false,
        &[("--share-browse-root", &root)],
    )?;
    let mut client = Peer::open(&link).await?;
    let read = "files.browseServerDir";
    let expected = json!([
        {"name":"src","isDirectory":true,"isSymlink":false},
        {"name":"note2","isDirectory":false,"isSymlink":false},
        {"name":"note10","isDirectory":false,"isSymlink":false}
    ]);
    for path in ["", "~", ".", "src/..", root.to_str().unwrap()] {
        let result = client.call(read, json!({"path":path})).await?;
        assert_eq!(result["result"]["entries"], expected);
        assert_eq!(result["result"]["resolvedPath"], json!(root));
    }
    for path in ["../", "~/.git", "note2"] {
        assert_eq!(client.call(read, json!({"path":path})).await?["ok"], false);
    }
    assert_eq!(
        client.call(read, json!({"path":"src"})).await?["result"]["entries"],
        json!([])
    );
    assert_eq!(
        client
            .call("ruca.ssh.readDirectory", json!({"dirPath":"~"}))
            .await?["result"]["entries"][0],
        json!({"name":"src","isDirectory":true})
    );
    let mut mobile = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(phone)?, "mobile")?,
        false,
    )
    .await?;
    assert_eq!(
        mobile.call(read, json!({"path":"~"})).await?["error"]["code"],
        "permission_denied"
    );
    drop(host);
    let closed = home.path().join("off.link");
    let _host = start(home.path(), "127.0.0.1:0", &closed, None, false, &[])?;
    let mut ungranted = Peer::open(&closed).await?;
    assert_eq!(
        ungranted.call(read, json!({"path":"~"})).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[tokio::test]
async fn peer_desktop_presence_is_deduplicated_and_requires_an_authenticated_grant() -> Result<()> {
    use peer::Peer;
    use serde_json::json;
    let tmp = tempdir()?;
    let link = tmp.path().join("desktop.link");
    let mobile = tmp.path().join("mobile.link");
    let mut host = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    host.args(["--peer-desktop-label", "machine_A", "Office"]);
    let _host = start_command(host, tmp.path(), "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let mut a = Peer::open(&link).await?;
    let mut a2 = Peer::open(&link).await?;
    let mut b = Peer::open(&link).await?;
    for peer in [&mut a, &mut a2] {
        assert_eq!(
            peer.call(
                "host.declareClient",
                json!({"clientInstanceId":"machine_A"})
            )
            .await?["result"],
            json!({})
        );
    }
    assert_eq!(
        b.call("host.peerDesktops", json!({})).await?["result"],
        json!({"peers":[{"name":"Office"}]})
    );
    assert_eq!(
        a.call("host.peerDesktops", json!({})).await?["result"],
        json!({"peers":[]})
    );
    drop(a);
    drop(a2);
    assert_eq!(
        b.call("host.peerDesktops", json!({"clientInstanceId":"machine_A"}))
            .await?["result"]["peers"],
        json!([])
    );
    assert_eq!(
        b.call("host.peerDesktops", json!({})).await?["result"]["peers"],
        json!([{"name":"Office"}])
    );
    let off = tmp.path().join("off.link");
    let _closed = start(tmp.path(), "127.0.0.1:0", &off, None, false, &[])?;
    let mut closed = Peer::open(&off).await?;
    assert_eq!(
        closed
            .call(
                "host.declareClient",
                json!({"clientInstanceId":"machine_B"})
            )
            .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        closed.call("host.peerDesktops", json!({})).await?["error"]["code"],
        "permission_denied"
    );
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert_eq!(
        phone.call("host.peerDesktops", json!({})).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[cfg(unix)]
#[path = "paired/formatter.rs"]
mod formatter;

#[cfg(unix)]
#[path = "paired/workspace_cleanup.rs"]
mod workspace_cleanup;

#[tokio::test]
async fn desktop_account_declarations_follow_the_control_socket_and_persist_only_as_owner_labels()
-> Result<()> {
    use peer::Peer;
    use serde_json::json;
    let tmp = tempdir()?;
    let profile = tmp.path();
    let link = profile.join("accounts");
    let phone = profile.join("phone");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.args(["--record-desktop-accounts", "--share-peer-desktops"]);
    let host = start_command(cmd, profile, "127.0.0.1:0", &link, Some(&phone), &[])?;
    let mut a = Peer::open(&link).await?;
    let mut b = Peer::open(&link).await?;
    let mut mobile = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&phone)?, "mobile")?,
        false,
    )
    .await?;
    let owner = || -> Result<Value> {
        let p = Command::new(env!("CARGO_BIN_EXE_ruca-host"))
            .arg("--identity-file")
            .arg(profile.join("host.db"))
            .arg("desktop-account-claims")
            .output()?;
        assert!(p.status.success(), "{:?}", p.stderr);
        Ok(serde_json::from_slice(&p.stdout)?)
    };
    const M: &str = "host.declareAccount";
    let first = json!({"id":"one","name":"회사","computer":"Office"});
    let second = json!({"id":"two","name":"동료"});
    assert_eq!(
        a.call("host.declareClient", json!({"clientInstanceId":"office_A"}))
            .await?["result"],
        json!({})
    );
    assert_eq!(
        a.call(M, json!({"account":first})).await?["result"],
        json!({})
    );
    assert_eq!(
        b.call(M, json!({"clientInstanceId":"office_B","account":second}))
            .await?["result"],
        json!({})
    );
    let both = owner()?;
    assert_eq!(both[0]["account"], first);
    assert_eq!(both[1]["account"], second);
    assert_eq!(
        a.call(M, json!({"account":first})).await?["result"],
        json!({})
    );
    assert_eq!(owner()?, both);
    for bad in [
        json!({}),
        json!({"account":{},"extra":1}),
        json!({"account":{"id":"","name":"x"}}),
        json!({"clientInstanceId":null,"account":null}),
        json!({"account":{"id":"x","name":"🐋".repeat(41)}}),
        json!({"account":{"id":"x","name":"","computer":null}}),
    ] {
        assert_eq!(a.call(M, bad).await?["error"]["code"], "invalid_params");
    }
    assert_eq!(
        mobile
            .call(M, json!({"clientInstanceId":"office_A","account":null}))
            .await?["result"],
        json!({})
    );
    assert_eq!(owner()?, both);
    assert_eq!(
        b.call(M, json!({"account":null})).await?["result"],
        json!({})
    );
    assert_eq!(owner()?.as_array().unwrap().len(), 1);
    assert_eq!(
        b.call("host.peerDesktops", json!({})).await?["result"],
        json!({"peers":[{"name":"another ruca"}]})
    );
    let closed_link = profile.join("closed");
    let _closed = start(profile, "127.0.0.1:0", &closed_link, None, false, &[])?;
    assert_eq!(
        Peer::open(&closed_link)
            .await?
            .call(M, json!({"clientInstanceId":"office_A","account":null}))
            .await?["error"]["code"],
        "permission_denied"
    );
    drop(a);
    drop(b);
    drop(mobile);
    drop(host);
    assert_eq!(owner()?[0]["account"], first);
    Ok(())
}

#[tokio::test]
async fn review_creation_is_not_inherited_from_github_reads_or_mobile_pairing() -> Result<()> {
    use ruca_transport::offer::ParsedOffer;
    use serde_json::json;
    let tmp = tempdir()?;
    let path = tmp.path().join("checkout");
    fs::create_dir_all(&path)?;
    for args in [
        vec!["init", "-q"],
        vec![
            "remote",
            "add",
            "origin",
            "https://github.com/acme/stack.git",
        ],
    ] {
        anyhow::ensure!(
            Command::new("git")
                .current_dir(&path)
                .args(args)
                .status()?
                .success()
        );
    }
    let home = tmp.path().join("profile");
    Store::new(home.clone()).add(&path)?;
    let runtime = home.join("runtime");
    let phone = home.join("phone");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &runtime,
        Some(&phone),
        false,
        &[("--share-github-checks", &path)],
    )?;
    let mut owner = peer::Peer::open(&runtime).await?;
    let mut mobile = peer::Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(&phone)?, "mobile")?,
        false,
    )
    .await?;
    let params = json!({"repo":path,"provider":"github","base":"parent","head":"child","title":"Safe fixture"});
    for peer in [&mut owner, &mut mobile] {
        for method in [
            "hostedReview.createStacked",
            "hostedReview.create",
            "hostedReview.getCreationEligibility",
            "hostedReview.forBranch",
        ] {
            assert_eq!(
                peer.call(method, params.clone()).await?["error"]["code"],
                "permission_denied"
            );
        }
        let caps = peer.call("status.get", json!({})).await?;
        let caps = caps["result"]["capabilities"]
            .as_array()
            .expect("status capability array");
        assert!(
            !caps
                .iter()
                .any(|v| v.as_str().is_some_and(|c| c.starts_with("hostedReview.")))
        );
    }
    Ok(())
}

#[tokio::test]
async fn linear_status_and_view_contents_require_explicit_runtime_grants() -> Result<()> {
    use ruca_transport::offer::ParsedOffer;
    let temp = tempdir()?;
    let runtime = temp.path().join("runtime");
    let phone = temp.path().join("phone");
    let _host = start(
        temp.path(),
        "127.0.0.1:0",
        &runtime,
        Some(&phone),
        false,
        &[],
    )?;
    let mut desktop = peer::Peer::open(&runtime).await?;
    let mut mobile = peer::Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(&phone)?, "mobile")?,
        false,
    )
    .await?;
    for client in [&mut desktop, &mut mobile] {
        for method in [
            "linear.status",
            "linear.testConnection",
            "linear.selectWorkspace",
            "github.listBindableAccounts",
            "github.validateAccountBinding",
            "linear.issueComments",
            "linear.issueSetState",
            "linear.getIssue",
            "linear.searchIssues",
            "linear.listIssues",
            "linear.agentIssueList",
            "linear.mcpListIssues",
            "linear.agentSearchIssues",
            "linear.listProjects",
            "linear.agentProjectList",
            "linear.getProject",
            "linear.listProjectIssues",
            "linear.listTeams",
            "linear.agentTeamList",
            "linear.agentTeamLabels",
            "linear.agentTeamMembers",
            "linear.agentTeamStates",
            "linear.teamStates",
            "linear.teamLabels",
            "linear.teamMembers",
            "linear.listCustomViews",
            "linear.getCustomView",
            "linear.listCustomViewIssues",
            "linear.listCustomViewProjects",
        ] {
            let reply = client.call(method, serde_json::json!({})).await?;
            assert_eq!(reply["error"]["code"], "permission_denied", "{method}");
        }
    }
    Ok(())
}

#[cfg(unix)]
#[path = "paired/agent_cli_update.rs"]
mod agent_cli_update;

#[cfg(unix)]
#[path = "paired/agent_teams.rs"]
mod agent_teams;

#[cfg(unix)]
#[path = "paired/file_copy_directory.rs"]
mod file_copy_directory;
#[path = "paired/file_delete_directory.rs"]
mod file_delete_directory;
#[path = "paired/file_move_directory.rs"]
mod file_move_directory;

#[cfg(unix)]
#[path = "paired/file_delete.rs"]
mod file_delete;

#[path = "paired/folder_upload.rs"]
mod folder_upload;

#[path = "paired/settings.rs"]
mod settings;

#[cfg(unix)]
#[path = "paired/agent_accounts.rs"]
mod agent_accounts;

#[path = "paired/plugins.rs"]
mod plugins;

#[path = "paired/google.rs"]
mod google;

#[path = "paired/managed.rs"]
mod managed;

#[path = "paired/bot_tools.rs"]
mod bot_tools;

#[path = "paired/discard.rs"]
mod discard;

#[path = "paired/commit_actions.rs"]
mod commit_actions;
