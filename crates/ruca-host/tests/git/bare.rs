use super::*;

#[tokio::test]
async fn a_worktree_of_a_bare_repository_is_shared_like_any_other() -> Result<()> {
    let temp = tempdir()?;
    let profile = temp.path().join("profile");
    let seed = temp.path().join("seed");
    fs::create_dir(&seed)?;
    git(&seed, &["init", "-q", "-b", "main"])?;
    // The switch below writes the exact bytes.
    git(&seed, &["config", "core.autocrlf", "false"])?;
    git(&seed, &["config", "user.name", "Fixture"])?;
    git(&seed, &["config", "user.email", "test@example.invalid"])?;
    fs::write(seed.join("file"), "first\n")?;
    git(&seed, &["add", "."])?;
    git(&seed, &["commit", "-qm", "first"])?;
    git(&seed, &["switch", "-qc", "feature"])?;
    fs::write(seed.join("file"), "second\n")?;
    git(&seed, &["commit", "-qam", "second"])?;
    git(&seed, &["switch", "-q", "main"])?;
    // The host reads no object that is a hard link.
    let clone = ["clone", "-q", "--bare", "--no-hardlinks"];
    git(temp.path(), &[&clone[..], &["seed", "store.git"]].concat())?;
    let folder = temp.path().join("store.git");
    git(&folder, &["config", "core.autocrlf", "false"])?;
    let store = Store::new(profile.clone());
    let project = store.add(&folder)?;
    let shown = store.create_worktree(&project, "work", Some(&temp.path().join("work")))?;
    let tip = shown.head.clone().unwrap();
    let link = profile.join("owner.link");
    let grants = [
        "--share-git",
        "--create-git-branches",
        "--switch-git-branches",
    ];
    let mobile = profile.join("mobile.link");
    let _host = start_with(&profile, &shown.path, &link, &mobile, &grants)?;
    let ask = |operation: Op| {
        inspect(
            Offer::read_file(&link).unwrap(),
            RuntimeRequest::Git {
                worktree: shown.path.to_str().unwrap().into(),
                operation,
            },
        )
    };
    let branches = ask(Op::Branches).await?;
    assert_eq!(
        branches["result"]["worktreePaths"],
        json!({"work":shown.path}),
        "{branches}"
    );
    let made = ask(Op::CreateBranch {
        name: "nested/made".into(),
        start: tip.clone(),
    })
    .await?;
    assert_eq!(made["result"]["outcome"], "landed", "{made}");
    assert_eq!(git(&folder, &["rev-parse", "nested/made"])?, tip);
    let switched = ask(Op::SwitchBranch {
        name: "feature".into(),
    })
    .await?;
    assert_eq!(switched["ok"], true, "{switched}");
    assert_eq!(fs::read_to_string(shown.path.join("file"))?, "second\n");
    // The repository's own HEAD and folder are left alone.
    assert_eq!(git(&folder, &["symbolic-ref", "HEAD"])?, "refs/heads/main");
    assert!(!folder.join("file").exists() && !folder.join("index").exists());
    Ok(())
}
