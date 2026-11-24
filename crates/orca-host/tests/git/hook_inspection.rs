use super::*;

#[tokio::test]
async fn paired_checkout_hooks_require_their_project_and_never_run_or_disclose_other_commands()
-> Result<()> {
    let tmp = tempdir()?;
    let root = tmp.path();
    let repo = root.join("checkout");
    let foreign = root.join("other");
    let profile = root.join("profile");
    fs::create_dir_all(repo.join(".orca"))?;
    fs::create_dir(&foreign)?;
    git(&repo, &["init", "-qb", "main"])?;
    git(&foreign, &["init", "-qb", "private"])?;
    let store = Store::new(profile.clone());
    let project = store.add(&repo)?;
    let other = store.add(&foreign)?;
    store.set_issue_command(&repo, Some("PRIVATE PROFILE COMMAND".into()))?;
    fs::write(repo.join(".orca/issue-command"), "PRIVATE LOCAL COMMAND")?;
    let link = profile.join("hook.link");
    let mobile = profile.join("hook.mobile");
    let _host = start_with(&profile, &repo, &link, &mobile, &["--share-repo-hooks"])?;
    let selector = project.runtime_id();
    let call = |file: &Path, selector: &str, check| {
        inspect(
            Offer::read_file(file).unwrap(),
            RuntimeRequest::RepoHooks {
                selector: selector.into(),
                check,
            },
        )
    };
    let none = call(&link, &selector, false).await?;
    assert_eq!(none["result"]["hasHooksFile"], false);
    assert_eq!(none["result"]["setupRunPolicy"], "ask");
    assert!(none["result"]["setupTrust"].is_null());
    let marker = root.join("unexpected-execution");
    let script = format!("touch {}", marker.display());
    fs::write(
        repo.join("orca.yaml"),
        format!(
            "scripts:\n  setup: '{script}'\n  archive: leave\nissueCommand: PRIVATE SHARED COMMAND\nsetupAgentStartupPolicy: wait-for-setup\ndefaultTabs:\n  - title: Passive\n  - title: Review\n    color: '#aBc'\n    command: verify\n"
        ),
    )?;
    let digest = |s: &str| {
        ring::digest::digest(&ring::digest::SHA256, s.as_bytes())
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    };
    let expected = format!("{script}\n\n# defaultTabs[2] Review\nverify");
    let show = call(&link, &selector, false).await?["result"].clone();
    assert_eq!(
        show["hooks"],
        json!({"scripts":{"setup":script,"archive":"leave"}})
    );
    assert_eq!(
        show["setupConfig"],
        json!({"source":"yaml","command":expected,"kind":"setup-and-default-tabs"})
    );
    assert_eq!(
        show["setupTrust"],
        json!({"contentHash":digest(&expected),"scriptContent":expected})
    );
    assert_eq!(show["archiveTrust"]["contentHash"], digest("leave"));
    let checked = call(&link, &selector, true).await?["result"].clone();
    assert_eq!(checked["status"], "ok");
    assert_eq!(checked["hasHooks"], true);
    assert_eq!(
        checked["hooks"]["setupAgentStartupPolicy"],
        "wait-for-setup"
    );
    assert_eq!(checked["hooks"]["defaultTabs"][1]["color"], "#aBc");
    assert!(!format!("{show}{checked}").contains("PRIVATE"));
    assert!(!marker.exists());
    let wrong = call(&link, &other.runtime_id(), false).await?;
    assert_eq!(wrong["error"]["code"], "permission_denied");
    assert_eq!(
        inspect(
            Offer::read_file(&link)?,
            RuntimeRequest::RepoIssueCommand {
                selector: selector.clone()
            }
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    let settings = profile.join("settings.link");
    let _settings = start_with(
        &profile,
        &repo,
        &settings,
        &profile.join("settings.mobile"),
        &["--share-repo-settings", "--share-issue-command"],
    )?;
    use super::search_refs::wire_method;
    assert!(
        call(&settings, &selector, true)
            .await
            .unwrap_err()
            .to_string()
            .contains("did not advertise")
    );
    assert_eq!(
        wire_method(
            &settings,
            Value::Null,
            "repo.hooks",
            json!({"repo":selector})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        wire_method(&mobile, Value::Null, "repo.hooks", json!({"repo":selector})).await?["error"]["code"],
        "permission_denied"
    );
    for check_method in ["repo.hooks", "repo.hooksCheck"] {
        let source = wire_method(
            &link,
            Value::Null,
            check_method,
            json!({"repo":selector,"createSource":{"kind":"branch","ref":"other"}}),
        )
        .await?;
        assert_eq!(source["error"]["code"], "hook_source_unavailable");
    }
    assert_eq!(
        wire_method(
            &link,
            Value::Null,
            "repo.hooksCheck",
            json!({"repo":selector,"wakeWslDistro":true})
        )
        .await?["result"],
        checked
    );
    fs::write(repo.join("orca.yaml"), "futureHook:\n  anything: true\n")?;
    let future = call(&link, &selector, true).await?;
    assert_eq!(
        future["result"],
        json!({"status":"ok","hasHooks":true,"hooks":null,"mayNeedUpdate":true})
    );
    fs::remove_file(repo.join("orca.yaml"))?;
    let outside = root.join("private-yaml");
    fs::write(&outside, "scripts: { setup: PRIVATE }")?;
    fs::hard_link(&outside, repo.join("orca.yaml"))?;
    let hard = call(&link, &selector, false).await?;
    assert_eq!(hard["error"]["code"], "hook_configuration_unavailable");
    assert!(!hard.to_string().contains("PRIVATE"));
    fs::remove_file(repo.join("orca.yaml"))?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, repo.join("orca.yaml"))?;
        assert_eq!(
            call(&link, &selector, true).await?["error"]["code"],
            "hook_configuration_unavailable"
        );
        fs::remove_file(repo.join("orca.yaml"))?;
    }
    fs::write(repo.join("orca.yaml"), vec![b'a'; 256 * 1024 + 1])?;
    assert_eq!(
        call(&link, &selector, false).await?["error"]["code"],
        "hook_configuration_unavailable"
    );
    #[cfg(unix)]
    {
        let moved = root.join("prior-checkout");
        fs::rename(&repo, &moved)?;
        std::os::unix::fs::symlink(&foreign, &repo)?;
        assert_eq!(
            call(&link, &selector, false).await?["error"]["code"],
            "permission_denied"
        );
        fs::remove_file(&repo)?;
        fs::rename(moved, &repo)?;
    }
    store.remove(&repo)?;
    store.add(&repo)?;
    assert_eq!(
        call(&link, &selector, false).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
