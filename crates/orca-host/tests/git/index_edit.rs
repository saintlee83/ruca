use super::*;

#[tokio::test]
async fn paired_git_edits_only_the_selected_worktree_index() -> Result<()> {
    for format in ["sha1", "sha256"] {
        let tmp = tempdir()?;
        let repo = tmp.path().join("repo");
        let wt = tmp.path().join("linked");
        let profile = tmp.path().join("profile");
        fs::create_dir(&repo)?;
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
        let store = Store::new(profile.clone());
        let project = store.add(&repo)?;
        fs::write(repo.join("doc"), "base\n")?;
        fs::write(repo.join("removed"), "base\n")?;
        fs::write(repo.join(".gitattributes"), "special filter=custom\n")?;
        git(&repo, &["add", "--all"])?;
        git(
            &repo,
            &[
                "-c",
                "user.email=user@example.invalid",
                "-c",
                "user.name=User",
                "commit",
                "-qm",
                "base",
            ],
        )?;
        store.create_worktree(&project, "topic", Some(&wt))?;
        fs::write(wt.join("doc"), "modified\n")?;
        fs::write(wt.join("-[literal]"), [0, 1, 2])?;
        fs::remove_file(wt.join("removed"))?;
        fs::write(wt.join("independent"), "already staged\n")?;
        git(&wt, &["add", "independent"])?;
        git(&wt, &["config", "core.ignorecase", "true"])?;
        let prior = git(&wt, &["ls-files", "--stage", "--", "independent"])?;
        let link = profile.join("write.link");
        let mobile = profile.join("mobile.link");
        let _host = start_with(&profile, &wt, &link, &mobile, &["--edit-git-index"])?;
        let edit = |tree: &Path, stage: bool, names: &[&str]| {
            let paths = names.iter().map(|n| n.to_string()).collect();
            RuntimeRequest::Git {
                worktree: tree.to_str().unwrap().into(),
                operation: if stage {
                    Op::Stage { paths }
                } else {
                    Op::Unstage { paths }
                },
            }
        };
        let call = |stage, paths: &[&str]| {
            inspect(Offer::read_file(&link).unwrap(), edit(&wt, stage, paths))
        };
        let staged = call(true, &["doc"]).await?;
        assert_eq!(staged["result"], json!({"ok":true}), "{staged}");
        assert_eq!(git(&wt, &["show", ":doc"])?, "modified");
        assert_eq!(call(true, &[]).await?["result"], json!({"ok":true}));
        assert_eq!(call(true, &["DOC"]).await?["ok"], false);
        let bulk = call(true, &["-[literal]", "removed"]).await?;
        assert_eq!(bulk["result"], json!({"ok":true}), "{bulk}");
        assert_eq!(
            git(&wt, &["diff", "--cached", "--name-status", "--", "removed"])?,
            "D\tremoved"
        );
        let bulk = call(false, &["doc", "-[literal]", "removed"]).await?;
        assert_eq!(bulk["result"], json!({"ok":true}), "{bulk}");
        assert_eq!(git(&wt, &["show", ":doc"])?, "base");
        assert_eq!(git(&wt, &["ls-files", "--cached", "--", "-[literal]"])?, "");
        assert_eq!(fs::read(wt.join("-[literal]"))?, [0, 1, 2]);
        assert_eq!(git(&wt, &["show", ":removed"])?, "base");
        assert!(!wt.join("removed").exists());
        assert_eq!(fs::read_to_string(wt.join("doc"))?, "modified\n");
        assert!(git(&repo, &["diff", "--cached", "--name-only"])?.is_empty());
        // Even if a later path fails, the first path and unrelated staged entries stay intact.
        fs::create_dir(wt.join("nested"))?;
        fs::write(wt.join("nested/private"), "private\n")?;
        store.add_as(&wt.join("nested"), ProjectKind::Folder)?;
        fs::write(wt.join("special"), "filter input\n")?;
        fs::write(wt.join(".gitignore"), "ignored\n")?;
        fs::write(wt.join("ignored"), "ignored\n")?;
        fs::hard_link(wt.join("nested/private"), wt.join("alias-file"))?;
        fs::create_dir(wt.join("folder"))?;
        fs::write(wt.join("folder/keep"), "keep staged")?;
        git(&wt, &["add", "folder/keep"])?;
        fs::remove_file(wt.join("folder/keep"))?;
        fs::remove_dir(wt.join("folder"))?;
        fs::write(wt.join("folder"), "file over index directory")?;
        for invalid in [
            "../elsewhere",
            ".git/HEAD",
            "nested/private",
            "alias-file",
            "folder",
            "special",
            "ignored",
        ] {
            let err = call(true, &["doc", invalid]).await?;
            assert_eq!(err["ok"], false, "accepted {invalid}: {err}");
            assert_eq!(git(&wt, &["show", ":doc"])?, "base");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(tmp.path(), wt.join("external"))?;
            assert_eq!(call(true, &["external/repo/doc"]).await?["ok"], false);
        }
        let admin = git(&wt, &["rev-parse", "--absolute-git-dir"])?;
        let lock = Path::new(&admin).join("index.lock");
        fs::write(&lock, "occupied")?;
        assert_eq!(
            call(true, &["doc"]).await?["error"]["code"],
            "git_index_locked"
        );
        assert_eq!(fs::read(&lock)?, b"occupied");
        fs::remove_file(lock)?;
        assert_eq!(
            inspect(Offer::read_file(&link)?, edit(&repo, true, &["doc"])).await?["error"]["code"],
            "permission_denied"
        );
        assert_eq!(
            inspect(
                Offer::read_file(&link)?,
                RuntimeRequest::Git {
                    worktree: wt.to_str().unwrap().into(),
                    operation: Op::Branches
                }
            )
            .await?["error"]["code"],
            "permission_denied"
        );
        let encoded = fs::read_to_string(&mobile)?;
        let mut hint: Value = serde_json::from_slice(
            &URL_SAFE_NO_PAD.decode(encoded.trim().strip_prefix("ruca://pair?code=").unwrap())?,
        )?;
        hint["scope"] = "runtime".into();
        let forged = format!(
            "ruca://pair?code={}",
            URL_SAFE_NO_PAD.encode(hint.to_string())
        );
        assert_eq!(
            inspect(Offer::read(forged.as_bytes())?, edit(&wt, true, &["doc"])).await?["error"]["code"],
            "permission_denied"
        );
        let read_link = profile.join("read.link");
        let _read_host = start(&profile, &wt, &read_link, &profile.join("read-mobile.link"))?;
        assert_eq!(
            inspect(Offer::read_file(&read_link)?, edit(&wt, true, &["doc"])).await?["error"]["code"],
            "permission_denied"
        );
        store.set_archived(&project, &wt, true)?;
        assert_eq!(
            call(true, &["doc"]).await?["error"]["code"],
            "permission_denied"
        );
        assert_eq!(
            git(&wt, &["ls-files", "--stage", "--", "independent"])?,
            prior
        );
    }
    Ok(())
}

#[tokio::test]
async fn paired_git_stage_and_unstage_before_the_first_commit() -> Result<()> {
    let tmp = tempdir()?;
    let repo = tmp.path().join("repo");
    let profile = tmp.path().join("profile");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-q", "-b", "main"])?;
    Store::new(profile.clone()).add(&repo)?;
    fs::write(repo.join("new"), "new")?;
    let link = profile.join("write.link");
    let _host = start_with(
        &profile,
        &repo,
        &link,
        &profile.join("mobile.link"),
        &["--edit-git-index"],
    )?;
    for stage in [true, false] {
        let paths = vec!["new".into()];
        let req = RuntimeRequest::Git {
            worktree: repo.to_str().unwrap().into(),
            operation: if stage {
                Op::Stage { paths }
            } else {
                Op::Unstage { paths }
            },
        };
        let reply = inspect(Offer::read_file(&link)?, req).await?;
        assert_eq!(reply["result"], json!({"ok":true}), "{reply}");
        assert_eq!(git(&repo, &["ls-files"])?, if stage { "new" } else { "" });
    }
    Ok(())
}

#[tokio::test]
async fn scoped_stage_is_atomic_and_preserves_conflicts_in_a_linked_checkout() -> Result<()> {
    let t = tempdir()?;
    let profile = t.path().join("profile");
    let primary = t.path().join("primary");
    let checkout = t.path().join("linked");
    fs::create_dir(&primary)?;
    git(&primary, &["init", "-qb", "main"])?;
    git(&primary, &["config", "user.name", "Fixture"])?;
    git(&primary, &["config", "user.email", "test@example.invalid"])?;
    fs::write(primary.join("conflict"), "base\n")?;
    fs::write(primary.join("tracked"), "old\n")?;
    fs::write(primary.join("removed"), "base\n")?;
    fs::write(primary.join(".gitignore"), "ignored*\n")?;
    fs::write(
        primary.join("orca.yaml"),
        "worktree:\n  sharedDirectories: [shared-yaml, ordinary]\n",
    )?;
    git(&primary, &["add", "."])?;
    git(&primary, &["commit", "-qm", "base"])?;
    let store = Store::new(profile.clone());
    let project = store.add(&primary)?;
    store.create_worktree(&project, "linked", Some(&checkout))?;
    store.set_shared_links(&primary, &["shared-profile".into()])?;
    fs::write(primary.join("conflict"), "main\n")?;
    git(&primary, &["commit", "-qam", "main"])?;
    fs::write(checkout.join("conflict"), "linked\n")?;
    git(&checkout, &["commit", "-qam", "linked"])?;
    assert!(
        !Command::new("git")
            .arg("-C")
            .arg(&checkout)
            .args(["merge", "--no-edit", "main"])
            .output()?
            .status
            .success()
    );
    let unmerged = git(&checkout, &["ls-files", "-u"])?;
    assert!(!unmerged.is_empty());
    let link = profile.join("write");
    let mobile = profile.join("mobile");
    let _host = start_with(&profile, &checkout, &link, &mobile, &["--edit-git-index"])?;
    let request = |scope: &str| RuntimeRequest::Git {
        worktree: checkout.to_str().unwrap().into(),
        operation: Op::StageScope {
            scope: scope.into(),
        },
    };
    let stage = |scope: &str| inspect(Offer::read_file(&link).unwrap(), request(scope));
    fs::write(checkout.join("tracked"), "tracked-new\n")?;
    fs::remove_file(checkout.join("removed"))?;
    fs::write(checkout.join("ordinary"), "regular even when configured")?;
    fs::write(checkout.join("ignored-test"), "ignored")?;
    for i in 0..140 {
        fs::write(checkout.join(format!("change-{i}")), format!("file {i}"))?;
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&primary, checkout.join("shared-yaml"))?;
        std::os::unix::fs::symlink(t.path().join("absent"), checkout.join("shared-profile"))?;
    }
    assert_eq!(
        stage("tracked").await?["result"],
        json!({"ok":true,"stagedScope":"tracked"})
    );
    assert_eq!(git(&checkout, &["show", ":tracked"])?, "tracked-new");
    assert!(
        git(
            &checkout,
            &["ls-files", "--", "removed", "ordinary", "change-1"]
        )?
        .is_empty()
    );
    assert_eq!(git(&checkout, &["ls-files", "-u"])?, unmerged);
    let before = git(&checkout, &["ls-files", "--stage"])?;
    fs::create_dir(checkout.join("private-folder"))?;
    fs::write(checkout.join("private-folder/secret"), "other project")?;
    store.add_as(&checkout.join("private-folder"), ProjectKind::Folder)?;
    let refused = stage("all").await?;
    assert_eq!(refused["error"]["code"], "permission_denied", "{refused}");
    assert_eq!(git(&checkout, &["ls-files", "--stage"])?, before);
    store.remove(&checkout.join("private-folder"))?;
    fs::remove_dir_all(checkout.join("private-folder"))?;
    fs::hard_link(checkout.join("ordinary"), checkout.join("unowned"))?;
    assert_eq!(stage("all").await?["ok"], false);
    assert_eq!(git(&checkout, &["ls-files", "--stage"])?, before);
    fs::remove_file(checkout.join("unowned"))?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&primary, checkout.join("unapproved-link"))?;
        assert_eq!(stage("all").await?["ok"], false);
        assert_eq!(git(&checkout, &["ls-files", "--stage"])?, before);
        fs::remove_file(checkout.join("unapproved-link"))?;
    }
    let response = stage("all").await?;
    assert_eq!(
        response["result"],
        json!({"ok":true,"stagedScope":"all"}),
        "{response}"
    );
    assert_eq!(
        git(&checkout, &["ls-files", "--", "change-*"])?
            .lines()
            .count(),
        140
    );
    assert_eq!(
        git(&checkout, &["show", ":ordinary"])?,
        "regular even when configured"
    );
    assert!(
        git(
            &checkout,
            &[
                "ls-files",
                "--",
                "shared-yaml",
                "shared-profile",
                "ignored-test"
            ]
        )?
        .is_empty()
    );
    assert_eq!(git(&checkout, &["ls-files", "-u"])?, unmerged);
    assert!(git(&primary, &["diff", "--name-only", "--cached"])?.is_empty());
    assert_eq!(stage("wrong").await?["error"]["code"], "invalid_params");
    let read = profile.join("inspect");
    let _read = start(&profile, &checkout, &read, &profile.join("inspect-mobile"))?;
    assert_eq!(
        inspect(Offer::read_file(&read)?, request("all")).await?["error"]["code"],
        "permission_denied"
    );
    store.set_archived(&project, &checkout, true)?;
    assert_eq!(stage("all").await?["error"]["code"], "permission_denied");
    Ok(())
}
