use super::search_refs::wire_method;
use super::*;
use orca_remote::HookSource;

fn commit(repo: &Path, text: &str) -> Result<String> {
    fs::write(repo.join("orca.yaml"), text)?;
    git(repo, &["add", "orca.yaml"])?;
    git(repo, &["commit", "-qm", "fixture"])?;
    git(repo, &["rev-parse", "HEAD"])
}
#[tokio::test]
async fn paired_source_hooks_use_the_selected_commit_and_retain_foreground_background_semantics()
-> Result<()> {
    let tmp = tempdir()?;
    let repo = tmp.path().join("source");
    let profile = tmp.path().join("profile");
    let link = profile.join("runtime.link");
    let mobile = profile.join("mobile.link");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-qb", "main"])?;
    git(&repo, &["config", "user.name", "fixture"])?;
    git(&repo, &["config", "user.email", "fixture@example.invalid"])?;
    let store = Store::new(profile.clone());
    let project = store.add(&repo)?;
    let selector = project.runtime_id();
    let _host = start_with(
        &profile,
        &repo,
        &link,
        &mobile,
        &["--share-repo-hook-sources"],
    )?;
    let call = |check, source| {
        inspect(
            Offer::read_file(&link).unwrap(),
            RuntimeRequest::RepoHookSource {
                selector: selector.clone(),
                check,
                source,
            },
        )
    };
    let base = || HookSource::Base { base_branch: None };
    assert_eq!(
        call(false, base()).await?["error"]["code"],
        "hook_source_not_found"
    );
    git(&repo, &["commit", "--allow-empty", "-qm", "no file"])?;
    let empty = git(&repo, &["rev-parse", "HEAD"])?;
    let main = commit(&repo, "scripts: { setup: primary }\n")?;
    git(&repo, &["checkout", "-qb", "topic"])?;
    let marker = tmp.path().join("unexpected-hook");
    let command = format!("touch {}", marker.display());
    let topic = commit(
        &repo,
        &format!(
            "scripts: {{ setup: '{command}', archive: snapshot }}\nissueCommand: PRIVATE\ndefaultTabs: [{{title: Review, command: verify}}]\n"
        ),
    )?;
    fs::write(repo.join("orca.yaml"), "scripts: { setup: working }\n")?;
    let branch = || HookSource::Branch {
        branch: "topic".into(),
        base_branch: Some("main".into()),
    };
    let result = call(false, branch()).await?;
    assert_eq!(result["result"]["resolvedCommit"], topic, "{result}");
    let show = &result["result"];
    assert_eq!(show["hooks"]["scripts"]["setup"], "working");
    let expected = format!("{command}\n\n# defaultTabs[1] Review\nverify");
    let expected_hash = ring::digest::digest(&ring::digest::SHA256, expected.as_bytes())
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    assert_eq!(
        show["setupTrust"],
        json!({"scriptContent":expected,"contentHash":expected_hash})
    );
    assert_eq!(show["archiveTrust"]["scriptContent"], "snapshot");
    assert!(!result.to_string().contains("PRIVATE"));
    let selected = call(true, branch()).await?;
    assert_eq!(selected["result"]["hooks"]["scripts"]["setup"], command);
    assert_eq!(selected["result"]["hasHooks"], true);
    assert_eq!(selected["result"]["mayNeedUpdate"], false);
    assert!(!marker.exists());
    let raw = json!({"repo":selector,"createSource":{"kind":"branch","ref":"topic"}});
    let mut background = raw.clone();
    background["background"] = true.into();
    background["wakeWslDistro"] = true.into();
    for params in [raw.clone(), background] {
        let check = wire_method(&link, Value::Null, "repo.hooksCheck", params).await?;
        assert_eq!(
            check["result"]["hooks"]["scripts"]["setup"], "working",
            "{check}"
        );
        assert!(check["result"].get("resolvedCommit").is_none());
    }
    assert_eq!(
        wire_method(&mobile, Value::Null, "repo.hooks", raw.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let info = |name: String| HookSource::Base {
        base_branch: Some(name),
    };
    assert_eq!(call(true, info(empty)).await?["result"]["hasHooks"], false);
    assert_eq!(call(true, base()).await?["result"]["resolvedCommit"], main);
    assert_eq!(
        call(
            true,
            HookSource::Branch {
                branch: "missing".into(),
                base_branch: Some(main.clone())
            }
        )
        .await?["result"]["resolvedCommit"],
        main
    );
    git(&repo, &["branch", "nested/child", &main])?;
    for not_a_branch in ["nested", "topic/absent"] {
        assert_eq!(
            call(
                true,
                HookSource::Branch {
                    branch: not_a_branch.into(),
                    base_branch: Some(main.clone())
                }
            )
            .await?["result"]["resolvedCommit"],
            main
        );
    }
    store.set_base(&repo, Some("topic"))?;
    assert_eq!(call(true, base()).await?["result"]["resolvedCommit"], topic);
    store.set_base(&repo, None)?;
    git(&repo, &["tag", "topic"])?;
    assert_eq!(
        call(true, info("topic".into())).await?["error"]["code"],
        "ref_ambiguous"
    );
    assert_eq!(
        call(true, info("refs/heads/topic".into())).await?["result"]["resolvedCommit"],
        topic
    );
    for bad in ["HEAD~1", "refs/tags/topic", "../main", "--help", ""] {
        assert_eq!(
            call(true, info(bad.into())).await?["error"]["code"],
            "invalid_params"
        );
    }
    let blob = git(&repo, &["rev-parse", "HEAD:orca.yaml"])?;
    assert_eq!(
        call(true, info(blob)).await?["error"]["code"],
        "hook_source_unavailable"
    );
    assert_eq!(
        call(true, info("missing".into())).await?["error"]["code"],
        "hook_source_not_found"
    );
    assert_eq!(
        call(true, info("0".repeat(40))).await?["error"]["code"],
        "hook_source_not_found"
    );
    let mut nullable = raw.clone();
    nullable["createSource"]["baseBranch"] = Value::Null;
    assert_eq!(
        wire_method(&link, Value::Null, "repo.hooks", nullable).await?["error"]["code"],
        "invalid_params"
    );
    let mut bad = raw.clone();
    bad["createSource"]["path"] = "/elsewhere".into();
    assert_eq!(
        wire_method(&link, Value::Null, "repo.hooks", bad).await?["error"]["code"],
        "invalid_params"
    );
    let other = tmp.path().join("foreign");
    fs::create_dir(&other)?;
    git(&other, &["init", "-qb", "main"])?;
    let other = store.add(&other)?;
    let mut foreign = raw.clone();
    foreign["repo"] = other.runtime_id().into();
    assert_eq!(
        wire_method(&link, Value::Null, "repo.hooks", foreign).await?["error"]["code"],
        "permission_denied"
    );
    let settings = profile.join("checkout.link");
    let _checkout = start_with(
        &profile,
        &repo,
        &settings,
        &profile.join("checkout.mobile"),
        &["--share-repo-hooks"],
    )?;
    assert!(
        inspect(
            Offer::read_file(&settings)?,
            RuntimeRequest::RepoHookSource {
                selector: selector.clone(),
                check: true,
                source: base()
            }
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("did not advertise")
    );
    assert_eq!(
        wire_method(&settings, Value::Null, "repo.hooks", raw.clone()).await?["error"]["code"],
        "hook_source_unavailable"
    );
    store.remove(&repo)?;
    store.add(&repo)?;
    assert_eq!(
        wire_method(&link, Value::Null, "repo.hooks", raw).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[test]
fn source_hooks_sha256_and_packed_objects_reject_links_oversize_and_changed_storage() -> Result<()>
{
    let tmp = tempdir()?;
    let repo = tmp.path().join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-qb", "main", "--object-format=sha256"])?;
    git(&repo, &["config", "user.name", "fixture"])?;
    git(&repo, &["config", "user.email", "fixture@example.invalid"])?;
    let store = Store::new(tmp.path().join("profile"));
    store.add(&repo)?;
    let first = commit(&repo, "scripts: {setup: first}\n")?;
    let good = || store.source_hook_inspection(&repo, (None, Some(&first)), true);
    assert_eq!(good()?["resolvedCommit"], first);
    let loose = repo
        .join(".git/objects")
        .join(&first[..2])
        .join(&first[2..]);
    let linked = tmp.path().join("external-object");
    fs::hard_link(&loose, &linked)?;
    assert!(good().is_err());
    fs::remove_file(&linked)?;
    #[cfg(unix)]
    {
        fs::rename(&loose, &linked)?;
        std::os::unix::fs::symlink(&linked, &loose)?;
        assert!(good().is_err());
        fs::remove_file(&loose)?;
        fs::rename(&linked, &loose)?;
        fs::remove_file(repo.join("orca.yaml"))?;
        std::os::unix::fs::symlink("private.yaml", repo.join("orca.yaml"))?;
        git(&repo, &["add", "orca.yaml"])?;
        git(&repo, &["commit", "-qm", "link"])?;
        assert!(
            store
                .source_hook_inspection(&repo, (None, Some("HEAD")), true)
                .is_err()
        );
        fs::remove_file(repo.join("orca.yaml"))?;
    }
    let large = commit(&repo, &"x".repeat(256 * 1024 + 1))?;
    assert!(
        store
            .source_hook_inspection(&repo, (None, Some(&large)), true)
            .is_err()
    );
    git(&repo, &["gc", "--prune=now"])?;
    assert_eq!(good()?["hooks"]["scripts"]["setup"], "first");
    let alternate = repo.join(".git/objects/info/alternates");
    fs::write(&alternate, "/outside")?;
    assert!(good().is_err());
    fs::remove_file(alternate)?;
    let invalid = &repo.join(".git/refs/heads/broken");
    fs::write(invalid, "not-an-oid\n")?;
    assert!(
        store
            .source_hook_inspection(&repo, (Some("broken"), Some(&first)), true)
            .is_err()
    );
    let packed = repo.join(".git/packed-refs");
    fs::hard_link(&packed, &linked)?;
    assert!(good().is_err());
    Ok(())
}
