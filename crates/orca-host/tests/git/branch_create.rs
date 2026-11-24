use super::*;

#[tokio::test]
async fn creates_only_new_local_branches_from_pinned_commits_and_tags() -> Result<()> {
    for fmt in ["sha1", "sha256"] {
        let temp = tempdir()?;
        let profile = temp.path().join("profile");
        let repo = temp.path().join("main");
        let wt = temp.path().join("linked");
        fs::create_dir(&repo)?;
        git(
            &repo,
            &[
                "init",
                "-q",
                "-b",
                "main",
                &format!("--object-format={fmt}"),
            ],
        )?;
        git(&repo, &["config", "user.name", "Fixture"])?;
        git(&repo, &["config", "user.email", "test@example.invalid"])?;
        fs::write(repo.join("tracked"), "base\n")?;
        git(&repo, &["add", "tracked"])?;
        git(&repo, &["commit", "-qm", "base"])?;
        let tip = git(&repo, &["rev-parse", "HEAD"])?;
        git(&repo, &["tag", "-a", "release", "-m", "tag"])?;
        let tag = git(&repo, &["rev-parse", "release"])?;
        let store = Store::new(profile.clone());
        let project = store.add(&repo)?;
        store.create_worktree(&project, "work", Some(&wt))?;
        fs::write(wt.join("tracked"), "partial\n")?;
        git(&wt, &["add", "tracked"])?;
        fs::write(wt.join("tracked"), "working\n")?;
        let index = git(&wt, &["write-tree"])?;
        git(&repo, &["branch", "packed/existing"])?;
        git(&repo, &["gc", "--quiet"])?;
        let link = profile.join("create.link");
        let mobile = profile.join("device.link");
        let _write = start_with(&profile, &wt, &link, &mobile, &["--create-git-branches"])?;
        let readonly = profile.join("read.link");
        let _read = start_with(
            &profile,
            &wt,
            &readonly,
            &profile.join("read-mobile.link"),
            &["--share-git", "--edit-git-index"],
        )?;
        let req = |tree: &Path, name: &str, id: &str| RuntimeRequest::Git {
            worktree: tree.to_str().unwrap().into(),
            operation: Op::CreateBranch {
                name: name.into(),
                start: id.into(),
            },
        };
        let create =
            |name: &str, id: &str| inspect(Offer::read_file(&link).unwrap(), req(&wt, name, id));
        for (name, start) in [
            ("nested/initial", tip.to_uppercase()),
            ("nested/tag", tag.clone()),
        ] {
            let answer = create(name, &start).await?;
            assert_eq!(
                answer["result"],
                json!({"outcome":"landed","branch":name,"commitId":start.to_lowercase()}),
                "{answer}"
            );
            assert_eq!(
                git(&repo, &["rev-parse", &format!("refs/heads/{name}")])?,
                tip
            );
            assert_eq!(
                git(&repo, &["reflog", "show", "-1", "--format=%H", name])?,
                tip
            );
        }
        for existing in ["nested/initial", "packed/existing"] {
            let duplicate = create(existing, &tip).await?;
            assert_eq!(duplicate["error"]["code"], "runtime_error");
            assert_eq!(
                duplicate["error"]["data"],
                json!({"existingBranch":existing})
            );
        }
        assert!(create("packed", &tip).await?["error"].get("data").is_none());
        let (a, b) = tokio::join!(create("race", &tip), create("race", &tip));
        let wins = [a?, b?].into_iter().filter(|r| r["ok"] == true).count();
        assert_eq!(wins, 1);
        for (name, id) in [
            ("nested/initial", tip.as_str()),
            ("packed", &tip),
            ("packed/existing/child", &tip),
            ("bad..ref", &tip),
            ("CON", &tip),
            ("bad", &tip[..7]),
            ("bad", "HEAD"),
        ] {
            assert_eq!(create(name, id).await?["ok"], false);
        }
        fs::write(repo.join(".git/refs/heads/busy.lock"), "local lock")?;
        assert_eq!(
            create("busy", &tip).await?["error"]["code"],
            "git_ref_locked"
        );
        assert_eq!(
            fs::read_to_string(repo.join(".git/refs/heads/busy.lock"))?,
            "local lock"
        );
        assert!(!repo.join(".git/refs/heads/busy").exists());
        assert_eq!(
            inspect(Offer::read_file(&readonly)?, req(&wt, "other", &tip)).await?["error"]["code"],
            "permission_denied"
        );
        assert_eq!(
            inspect(Offer::read_file(&link)?, req(&repo, "other", &tip)).await?["error"]["code"],
            "permission_denied"
        );
        let code = fs::read_to_string(&mobile)?;
        let mut hint: Value = serde_json::from_slice(
            &URL_SAFE_NO_PAD.decode(code.trim().strip_prefix("ruca://pair?code=").unwrap())?,
        )?;
        hint["scope"] = "runtime".into();
        let forged = format!(
            "ruca://pair?code={}",
            URL_SAFE_NO_PAD.encode(hint.to_string())
        );
        assert_eq!(
            inspect(Offer::read(forged.as_bytes())?, req(&wt, "other", &tip)).await?["error"]["code"],
            "permission_denied"
        );
        #[cfg(unix)]
        {
            let outside = temp.path().join("outside");
            fs::create_dir(&outside)?;
            std::os::unix::fs::symlink(&outside, repo.join(".git/refs/heads/redirect"))?;
            std::os::unix::fs::symlink(&outside, repo.join(".git/logs/refs/heads/wronglog"))?;
            for name in ["redirect/escape", "wronglog/escape"] {
                assert_eq!(create(name, &tip).await?["ok"], false);
            }
            assert_eq!(fs::read_dir(&outside)?.count(), 0);
        }
        assert_eq!(git(&wt, &["branch", "--show-current"])?, "work");
        assert_eq!(git(&wt, &["write-tree"])?, index);
        assert_eq!(fs::read_to_string(wt.join("tracked"))?, "working\n");
        let protected = repo.join(".git/refs/heads/another-project");
        fs::create_dir(&protected)?;
        store.add_as(&protected, ProjectKind::Folder)?;
        assert_eq!(
            create("another-project/ref", &tip).await?["error"]["code"],
            "permission_denied"
        );
        assert!(!protected.join("ref").exists());
        let secrets = repo.join(".git/refs/heads/credentials");
        fs::create_dir(&secrets)?;
        let sensitive = secrets.join("invite");
        let _sensitive = start_with(
            &profile,
            &wt,
            &sensitive,
            &profile.join("sensitive-mobile.link"),
            &["--create-git-branches"],
        )?;
        assert_eq!(
            inspect(
                Offer::read_file(&sensitive)?,
                req(&wt, "credentials/ref", &tip)
            )
            .await?["error"]["code"],
            "permission_denied"
        );
        assert!(!secrets.join("ref").exists());
        store.set_archived(&project, &wt, true)?;
        assert_eq!(
            create("revoked", &tip).await?["error"]["code"],
            "permission_denied"
        );
        store.set_archived(&project, &wt, false)?;
        store.remove(&repo)?;
        store.add(&repo)?;
        assert_eq!(
            create("renewed", &tip).await?["error"]["code"],
            "permission_denied"
        );
    }
    Ok(())
}
