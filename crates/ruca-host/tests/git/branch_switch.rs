use super::*;
use std::path::PathBuf;

#[tokio::test]
async fn only_the_approved_clean_checkout_switches_existing_local_branches() -> Result<()> {
    for format in ["sha1", "sha256"] {
        let d = tempdir()?;
        let profile = d.path().join("profile");
        let root = d.path().join("repo");
        let wt = d.path().join("work");
        fs::create_dir(&root)?;
        git(
            &root,
            &["init", "-qb", "main", &format!("--object-format={format}")],
        )?;
        // These assertions check the exact bytes installed by a branch switch.
        git(&root, &["config", "core.autocrlf", "false"])?;
        git(&root, &["config", "user.name", "Fixture"])?;
        git(&root, &["config", "user.email", "qa@example.invalid"])?;
        fs::write(root.join("a"), "base\n")?;
        git(&root, &["add", "a"])?;
        git(&root, &["commit", "-qm", "base"])?;
        git(&root, &["switch", "-qc", "feature"])?;
        fs::write(root.join("a"), "updated\n")?;
        fs::write(root.join("new"), "extra\n")?;
        fs::create_dir(root.join("한글"))?;
        fs::write(root.join("한글/자료.txt"), "자료\n")?;
        git(&root, &["add", "."])?;
        git(&root, &["commit", "-qm", "feature"])?;
        let target = git(&root, &["rev-parse", "HEAD"])?;
        git(&root, &["switch", "-q", "main"])?;
        let base = git(&root, &["rev-parse", "HEAD"])?;
        let store = Store::new(profile.clone());
        let project = store.add(&root)?;
        store.create_worktree(&project, "work", Some(&wt))?;
        git(&root, &["gc", "--quiet"])?;
        let link = profile.join("switch.link");
        let mobile = profile.join("mobile.link");
        let _host = start_with(&profile, &wt, &link, &mobile, &["--switch-git-branches"])?;
        let old = profile.join("create.link");
        let _original = start_with(
            &profile,
            &wt,
            &old,
            &profile.join("other.link"),
            &["--create-git-branches", "--share-git", "--edit-git-index"],
        )?;
        let invoke = |cred: &Path, path: &Path, name: &str| {
            inspect(
                Offer::read_file(cred).unwrap(),
                RuntimeRequest::Git {
                    worktree: path.to_str().unwrap().into(),
                    operation: Op::SwitchBranch { name: name.into() },
                },
            )
        };
        for (cred, path) in [(&old, &wt), (&link, &root)] {
            assert_eq!(
                invoke(cred, path, "feature").await?["error"]["code"],
                "permission_denied"
            );
        }
        assert_eq!(
            invoke(&link, &wt, "main").await?["error"]["code"],
            "git_switch_busy"
        );
        for name in [
            "--detach",
            "../feature",
            "refs/remotes/origin/foo",
            "HEAD",
            "@{-1}",
        ] {
            assert_eq!(invoke(&link, &wt, name).await?["ok"], false);
        }
        let admin = PathBuf::from(git(&wt, &["rev-parse", "--absolute-git-dir"])?);
        fs::write(admin.join("index.lock"), "local Git lock")?;
        assert_eq!(
            invoke(&link, &wt, "feature").await?["error"]["code"],
            "git_switch_busy"
        );
        assert_eq!(
            fs::read_to_string(admin.join("index.lock"))?,
            "local Git lock"
        );
        fs::remove_file(admin.join("index.lock"))?;
        // A stopped `git am` in another checkout holds that one's branch only.
        fs::create_dir(root.join(".git/rebase-apply"))?;
        fs::write(root.join(".git/rebase-apply/applying"), "")?;
        fs::write(wt.join("a"), "staged\n")?;
        git(&wt, &["add", "a"])?;
        fs::write(wt.join("a"), "working\n")?;
        let saved = git(&wt, &["write-tree"])?;
        assert_eq!(
            invoke(&link, &wt, "feature").await?["error"]["code"],
            "git_switch_dirty"
        );
        assert_eq!(git(&wt, &["write-tree"])?, saved);
        assert_eq!(fs::read_to_string(wt.join("a"))?, "working\n");
        git(&wt, &["restore", "--staged", "--worktree", "a"])?;
        fs::write(wt.join("unlisted"), "mine")?;
        assert_eq!(
            invoke(&link, &wt, "feature").await?["error"]["code"],
            "git_switch_dirty"
        );
        fs::remove_file(wt.join("unlisted"))?;
        fs::write(root.join(".git/info/exclude"), "new\n")?;
        fs::write(wt.join("new"), "ignored personal data")?;
        assert_eq!(
            invoke(&link, &wt, "feature").await?["error"]["code"],
            "git_switch_dirty"
        );
        assert_eq!(fs::read_to_string(wt.join("new"))?, "ignored personal data");
        assert_eq!(git(&wt, &["symbolic-ref", "--short", "HEAD"])?, "work");
        fs::remove_file(wt.join("new"))?;
        let nested = wt.join("owned");
        fs::create_dir(&nested)?;
        store.add_as(&nested, ProjectKind::Folder)?;
        assert_eq!(
            invoke(&link, &wt, "feature").await?["error"]["code"],
            "permission_denied"
        );
        store.remove(&nested)?;
        fs::remove_dir(nested)?;
        #[cfg(unix)]
        {
            let subdir = wt.join("nested-terminal");
            fs::create_dir(&subdir)?;
            let session = ruca_sessions::Store::at(&profile)?.start(
                &subdir,
                &["/bin/sleep".into(), "40".into()],
                Path::new(env!("CARGO_BIN_EXE_ruca-host")),
            )?;
            let answer = invoke(&link, &wt, "feature").await?;
            session.stop()?;
            for _ in 0..100 {
                if !ruca_sessions::activity::checkout_busy(&profile, &fs::canonicalize(&wt)?)? {
                    break;
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            assert_eq!(answer["error"]["code"], "git_switch_busy", "{answer}");
            fs::remove_dir(subdir)?;
        }
        let activity = ruca_workspace::index::activity::begin_in(&profile, &wt)?;
        assert_eq!(
            invoke(&link, &wt, "feature").await?["error"]["code"],
            "git_switch_busy"
        );
        drop(activity);
        fs::write(admin.join("MERGE_HEAD"), &base)?;
        assert_eq!(
            invoke(&link, &wt, "feature").await?["error"]["code"],
            "git_switch_busy"
        );
        fs::remove_file(admin.join("MERGE_HEAD"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let hook = root.join(".git/hooks/post-checkout");
            fs::write(&hook, "#!/bin/sh\nprintf unexpected > ran-switch-hook\n")?;
            fs::set_permissions(hook, fs::Permissions::from_mode(0o755))?;
        }
        let ans = invoke(&link, &wt, "feature").await?;
        assert_eq!(
            ans["result"],
            json!({"ok":true,"branch":"feature","head":target}),
            "{ans}"
        );
        assert_eq!(git(&wt, &["rev-parse", "HEAD"])?, target);
        assert_eq!(git(&root, &["rev-parse", "HEAD"])?, base);
        assert_eq!(fs::read_to_string(wt.join("a"))?, "updated\n");
        assert_eq!(fs::read_to_string(wt.join("new"))?, "extra\n");
        assert_eq!(fs::read_to_string(wt.join("한글/자료.txt"))?, "자료\n");
        assert_eq!(git(&wt, &["status", "--porcelain"])?, "");
        assert!(!wt.join("ran-switch-hook").exists());
        assert_eq!(
            git(&wt, &["reflog", "-1", "--format=%gs"])?,
            "checkout: moving from work to feature"
        );
        fs::write(wt.join("a"), "dirty\n")?;
        assert_eq!(
            invoke(&link, &wt, "feature").await?["result"],
            ans["result"]
        );
        fs::write(wt.join("a"), "updated\n")?;
        let back = invoke(&link, &wt, "work").await?;
        assert_eq!(
            back["result"],
            json!({"ok":true,"branch":"work","head":base}),
            "{back}"
        );
        assert!(!wt.join("new").exists());
        assert_eq!(fs::read_to_string(wt.join("a"))?, "base\n");
        store.set_archived(&project, &wt, true)?;
        assert_eq!(
            invoke(&link, &wt, "feature").await?["error"]["code"],
            "permission_denied"
        );
        store.set_archived(&project, &wt, false)?;
        store.remove(&root)?;
        store.add(&root)?;
        assert_eq!(
            invoke(&link, &wt, "feature").await?["error"]["code"],
            "permission_denied"
        );
    }
    Ok(())
}
