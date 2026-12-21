use super::{search_refs::wire_method, *};
use ruca_remote::task_folder::{MemberDiff, Status};
use std::path::PathBuf;

const STATUS: &str = "git.taskFolderStatus";
const DIFF: &str = "git.taskFolderMemberDiff";

struct Fixture {
    home: tempfile::TempDir,
    folder: PathBuf,
    link: PathBuf,
    mobile: PathBuf,
    store: Store,
}
impl Fixture {
    fn new() -> Result<Self> {
        let home = tempdir()?;
        let folder = ruca_workspace::canonical_path(home.path())?.join("task");
        fs::create_dir(&folder)?;
        let profile = home.path().join("profile");
        let store = Store::new(profile.clone());
        store.add_as(&folder, ProjectKind::Folder)?;
        Ok(Self {
            home,
            folder,
            link: profile.join("runtime.link"),
            mobile: profile.join("mobile.link"),
            store,
        })
    }
    fn isolated(&self, cmd: &mut Command) {
        cmd.env("HOME", self.home.path())
            .env("XDG_CONFIG_HOME", self.home.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.home.path().join("empty"))
            .env("GIT_ALLOW_PROTOCOL", "")
            .env("GIT_TERMINAL_PROMPT", "0");
    }
    fn git(&self, path: &Path, args: &[&str]) -> Result<()> {
        let mut cmd = Command::new("git");
        self.isolated(&mut cmd);
        let out = cmd
            .current_dir(path)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(args)
            .output()?;
        anyhow::ensure!(
            out.status.success(),
            "Git fixture failed {}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(())
    }
    fn member(&self, name: &str, attach: bool) -> Result<PathBuf> {
        let root = self.folder.join(name);
        fs::create_dir(&root)?;
        self.git(&root, &["init", "-q", "--template=", "-b", "main"])?;
        fs::write(root.join("tracked"), "initial\n")?;
        self.git(&root, &["add", "tracked"])?;
        self.git(&root, &["commit", "-qm", "initial"])?;
        self.store.add(&root)?;
        if attach {
            self.attach(&root, true)?;
        }
        Ok(root)
    }
    fn attach(&self, path: &Path, attach: bool) -> Result<()> {
        let reg = self.store.folder_registration(&self.folder)?;
        let list = self.store.folder_worktrees(&reg)?;
        let items = if attach {
            list.available
        } else {
            list.attached
        };
        let item = items.iter().find(|m| m.workspace.path == path).unwrap();
        self.store.set_folder_attachment(&reg, item, attach)?;
        Ok(())
    }
    fn start(&self, status: &[&Path], diff: &[&Path]) -> Result<Host> {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        self.isolated(&mut cmd);
        for (flag, items) in [
            ("--share-task-folder-status", status),
            ("--share-task-folder-diff", diff),
        ] {
            for item in items {
                cmd.arg(flag).arg(&self.folder).arg(item);
            }
        }
        start_command(self.store.profile_dir(), &self.link, &self.mobile, cmd)
    }
    async fn read(&self, method: &str, params: Value) -> Result<Value> {
        wire_method(&self.link, Value::Null, method, params).await
    }
    fn request(&self, member: &Path, file: &str) -> Value {
        json!({"worktree":self.folder,"memberRootPath":member,"filePath":file})
    }
}

#[tokio::test]
async fn task_folder_status_groups_index_and_work_changes_and_detects_a_second_edit() -> Result<()>
{
    let f = Fixture::new()?;
    let root = f.member("approved", true)?;
    fs::write(root.join("tracked"), "staged\n")?;
    f.git(&root, &["add", "tracked"])?;
    fs::write(root.join("tracked"), "version1\n")?;
    let _host = f.start(&[&root], &[&root])?;
    let selector = f.store.folder_registration(&f.folder)?.folder_workspace_id;
    let seen = inspect(
        Offer::read_file(&f.link)?,
        RuntimeRequest::TaskFolderStatus(Status {
            worktree: selector.clone(),
        }),
    )
    .await?;
    let result = &seen["result"];
    assert_eq!(result["totalChangedFiles"], 1, "{seen}");
    assert_eq!(result["workspaceRoot"], json!(f.folder));
    let member = &result["repositories"][0];
    assert_eq!(member["rootPath"], json!(root));
    assert_eq!(member["branch"], "main");
    assert_eq!(
        member["changes"],
        json!([{"path":"tracked","indexStatus":"M","worktreeStatus":"M","untracked":false,"staged":true,"unstaged":true}])
    );
    assert!(!seen.to_string().contains("version1"));
    let token = member["statusToken"].as_str().unwrap().to_owned();
    let call = || {
        inspect(
            Offer::read_file(&f.link).unwrap(),
            RuntimeRequest::TaskFolderMemberDiff(MemberDiff {
                worktree: selector.clone(),
                member_root_path: root.to_str().unwrap().into(),
                file_path: "tracked".into(),
                old_path: None,
                untracked: false,
                expected_status: Some(token.clone()),
            }),
        )
    };
    let shown = call().await?;
    let patch = shown["result"]["diff"].as_str().unwrap();
    for label in [
        "=== Staged",
        "-initial",
        "+staged",
        "=== Unstaged",
        "-staged",
        "+version1",
    ] {
        assert!(patch.contains(label), "{patch}");
    }
    let tracked = root.join("tracked");
    let timestamp = fs::metadata(&tracked)?.modified()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        // The contents and the porcelain status are already modified.
        // A chmod changes the diff without changing the mtime or file size.
        let original = fs::metadata(&tracked)?.permissions();
        let toggled = fs::Permissions::from_mode(original.mode() ^ 0o100);
        fs::set_permissions(&tracked, toggled)?;
        assert_eq!(fs::metadata(&tracked)?.modified()?, timestamp);
        let stale = call().await?;
        assert_eq!(stale["error"]["code"], "task_folder_changed");
        fs::set_permissions(&tracked, original)?;
        assert_eq!(call().await?["result"]["diff"], patch);
    }
    fs::write(&tracked, "version2\n")?;
    fs::File::options()
        .write(true)
        .open(&tracked)?
        .set_modified(timestamp)?;
    let stale = call().await?;
    assert_eq!(stale["error"]["code"], "task_folder_changed");
    assert!(!stale.to_string().contains("version2"));
    assert_eq!(fs::read_to_string(root.join("tracked"))?, "version2\n");
    Ok(())
}

#[tokio::test]
async fn task_folder_only_includes_approved_attachments_and_separates_content_grants() -> Result<()>
{
    let f = Fixture::new()?;
    let a = f.member("visible", true)?;
    let b = f.member("diff-only", true)?;
    let hidden = f.member("unshared", true)?;
    let unrelated = f.member("not-attached", false)?;
    for root in [&a, &b, &hidden, &unrelated] {
        fs::write(root.join("new-file"), "new contents\n")?;
    }
    let _host = f.start(&[&a], &[&b])?;
    let p = json!({"worktree":f.folder});
    let status = f.read(STATUS, p.clone()).await?;
    assert_eq!(
        status["result"]["repositories"].as_array().unwrap().len(),
        1
    );
    assert_eq!(status["result"]["repositories"][0]["rootPath"], json!(a));
    for private in ["diff-only", "unshared", "not-attached", "new contents"] {
        assert!(!status.to_string().contains(private));
    }
    for root in [&a, &hidden, &unrelated] {
        let mut req = f.request(root, "new-file");
        req["untracked"] = true.into();
        assert_eq!(
            f.read(DIFF, req).await?["error"]["code"],
            "permission_denied"
        );
    }
    let mut req = f.request(&b, "new-file");
    req["untracked"] = true.into();
    assert_eq!(
        f.read(DIFF, req.clone()).await?["result"]["diff"],
        "--- /dev/null\n+++ b/new-file\n+new contents\n+"
    );
    for (method, params) in [(STATUS, p), (DIFF, req)] {
        let reply = wire_method(&f.mobile, Value::Null, method, params).await?;
        assert_eq!(reply["error"]["code"], "permission_denied");
    }
    assert_eq!(
        f.read(STATUS, json!({"worktree":f.folder,"members":[hidden]}))
            .await?["error"]["code"],
        "invalid_params"
    );
    assert_eq!(
        f.read(DIFF, f.request(&b, "tracked")).await?["error"]["code"],
        "permission_denied"
    );
    f.attach(&a, false)?;
    assert_eq!(
        f.read(STATUS, json!({"worktree":f.folder})).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn task_folder_excludes_linked_and_nested_files_and_rejects_checkout_replacement()
-> Result<()> {
    use std::os::unix::fs::symlink;
    let f = Fixture::new()?;
    let root = f.member("approved", true)?;
    let private = f.member("private", true)?;
    let ordinary = root.join("ordinary");
    fs::write(&ordinary, "reviewed\n")?;
    let _host = f.start(&[&root], &[&root])?;
    let params = json!({"worktree":f.folder});
    let before = f.read(STATUS, params.clone()).await?;
    let token = &before["result"]["repositories"][0]["statusToken"];
    assert!(token.is_string());
    fs::remove_file(&ordinary)?;
    symlink(private.join("tracked"), &ordinary)?;
    symlink(&private, root.join("other"))?;
    fs::hard_link(private.join("tracked"), root.join("hidden-link"))?;
    let inner = root.join("nested");
    fs::create_dir(&inner)?;
    f.git(&inner, &["init", "-q", "--template=", "-b", "main"])?;
    fs::write(inner.join("hidden"), "hidden\n")?;
    let status = f.read(STATUS, params.clone()).await?;
    assert_eq!(status["result"]["totalChangedFiles"], 0, "{status}");
    for name in ["ordinary", "other/tracked", "hidden-link", "nested/hidden"] {
        let mut req = f.request(&root, name);
        req["untracked"] = true.into();
        let denied = f.read(DIFF, req).await?;
        assert_eq!(denied["error"]["code"], "permission_denied");
        assert!(!denied.to_string().contains("initial"));
    }
    let mut req = f.request(&root, "ordinary");
    req["untracked"] = true.into();
    req["expectedStatus"] = token.clone();
    assert_eq!(
        f.read(DIFF, req).await?["error"]["code"],
        "task_folder_changed"
    );
    fs::rename(&root, f.folder.join("old"))?;
    fs::rename(&private, &root)?;
    assert_eq!(
        f.read(STATUS, params).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        f.read(DIFF, f.request(&root, "tracked")).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[tokio::test]
async fn task_folder_linked_checkout_limits_previews_and_expires_after_project_reregistration()
-> Result<()> {
    let f = Fixture::new()?;
    let primary = f.member("primary", false)?;
    let root = f.folder.parent().unwrap().join("linked");
    f.git(
        &primary,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "topic",
            root.to_str().unwrap(),
        ],
    )?;
    f.attach(&root, true)?;
    let sample = "한글".repeat(10_000);
    fs::write(root.join("added"), &sample)?;
    fs::write(root.join("binary"), b"\0binary")?;
    let _host = f.start(&[&root], &[&root])?;
    let params = json!({"worktree":f.folder});
    let status = f.read(STATUS, params.clone()).await?;
    assert_eq!(
        status["result"]["repositories"][0]["branch"], "topic",
        "{status}"
    );
    let mut req = f.request(&root, "added");
    req["untracked"] = true.into();
    let reply = f.read(DIFF, req.clone()).await?;
    let text = reply["result"]["diff"].as_str().unwrap();
    assert!(text.ends_with("... (file preview truncated)"));
    assert!(!text.contains('\u{fffd}'));
    assert!(text.len() < sample.len());
    req["filePath"] = "binary".into();
    assert_eq!(f.read(DIFF, req.clone()).await?["result"]["diff"], "");
    f.store.remove(&primary)?;
    f.store.add(&primary)?;
    f.attach(&root, true)?;
    assert_eq!(
        f.read(STATUS, params).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        f.read(DIFF, req).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[tokio::test]
async fn task_folder_diff_matches_the_actual_staged_rename_and_rejects_old_path_substitution()
-> Result<()> {
    let f = Fixture::new()?;
    let a = f.member("first", true)?;
    let b = f.member("second", true)?;
    f.git(&a, &["mv", "tracked", "moved"])?;
    fs::write(b.join("added"), "private\n")?;
    let _host = f.start(&[&a, &b], &[&a])?;
    let status = f.read(STATUS, json!({"worktree":f.folder})).await?;
    let rows = status["result"]["repositories"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(status["result"]["totalChangedFiles"], 2);
    assert_eq!(rows[0]["changes"][0]["oldPath"], "tracked");
    assert_eq!(rows[0]["changes"][0]["indexStatus"], "R");
    let mut q = f.request(&a, "moved");
    q["oldPath"] = "tracked".into();
    let shown = f.read(DIFF, q.clone()).await?;
    assert!(
        shown["result"]["diff"]
            .as_str()
            .unwrap()
            .contains("rename from tracked\nrename to moved")
    );
    q["oldPath"] = "unrelated".into();
    assert_eq!(
        f.read(DIFF, q).await?["error"]["code"],
        "task_folder_changed"
    );
    for name in [
        "../second/added",
        ".git/config",
        "/absolute",
        "./tracked",
        "a/../b",
    ] {
        assert_eq!(
            f.read(DIFF, f.request(&a, name)).await?["error"]["code"],
            "invalid_params"
        );
    }
    f.store.remove(&f.folder)?;
    f.store.add_as(&f.folder, ProjectKind::Folder)?;
    f.attach(&a, true)?;
    assert_eq!(
        f.read(DIFF, f.request(&a, "moved")).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
