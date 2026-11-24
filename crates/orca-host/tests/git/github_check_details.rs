use super::*;
use orca_workspace::accounts::{References, Service};

#[tokio::test]
async fn paired_github_details_require_the_same_registration_origin_and_account() -> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let repo = tmp.path().join("shared");
    let other = tmp.path().join("private");
    for path in [&repo, &other] {
        fs::create_dir(path)?;
        git(path, &["init", "-qb", "main"])?;
        git(
            path,
            &[
                "remote",
                "add",
                "origin",
                "git@github.com:Owner/Project.git",
            ],
        )?;
    }
    let store = Store::new(home.clone());
    let registered = store.add(&repo)?;
    let foreign = store.add(&other)?;
    let link = home.join("checks.link");
    let mobile = home.join("checks.mobile");
    let _host = start_with(
        &home,
        &repo,
        &link,
        &mobile,
        &["--share-github-check-details"],
    )?;
    let select = registered.runtime_id();
    let query = |path: &Path, selector: &str, target: Option<Value>| {
        inspect(
            Offer::read_file(path).unwrap(),
            RuntimeRequest::GithubPrCheckDetails {
                selector: selector.into(),
                check_run: None,
                workflow_run: None,
                check_name: Some("manual".into()),
                url: Some("https://example.invalid/show".into()),
                pr_repo: target,
            },
        )
    };
    let expected = json!({"name":"manual","url":"https://example.invalid/show","detailsUrl":"https://example.invalid/show","status":null,"conclusion":null,"startedAt":null,"completedAt":null,"title":null,"summary":null,"text":null,"jobs":[],"annotations":[]});
    let matching = json!({"owner":"owner","repo":"project","host":"GitHub.com"});
    assert_eq!(
        query(&link, &select, Some(matching.clone())).await?["result"],
        expected
    );
    for target in [
        json!({"owner":"owner","repo":"private"}),
        json!({"owner":"owner","repo":"project","host":"enterprise.invalid"}),
    ] {
        assert_eq!(
            query(&link, &select, Some(target)).await?["error"]["code"],
            "permission_denied"
        );
    }
    assert_eq!(
        query(&link, &foreign.runtime_id(), None).await?["error"]["code"],
        "permission_denied"
    );
    let fallback=super::search_refs::wire_method(&link,json!([]),"github.prCheckDetails",json!({"repo":select,"prRepo":{"owner":"owner","repo":"project","host":null},"checkName":"","url":""})).await?;
    assert_eq!(fallback["result"]["name"], "Check");
    assert_eq!(fallback["result"]["detailsUrl"], Value::Null);
    let forged = super::search_refs::wire_method(
        &mobile,
        json!(["caller.orca-cli.v1"]),
        "github.prCheckDetails",
        json!({"repo":select}),
    )
    .await?;
    assert_eq!(forged["error"]["code"], "permission_denied");
    let review = super::search_refs::wire_method(
        &link,
        json!([]),
        "github.prComments",
        json!({"repo":select,"prNumber":7}),
    )
    .await?;
    assert_eq!(review["ok"], false);
    let baseline = home.join("default.link");
    let _baseline = start_with(
        &home,
        &repo,
        &baseline,
        &home.join("default.mobile"),
        &["--share-repo-settings", "--share-git"],
    )?;
    assert_eq!(
        query(&baseline, &select, None).await?["error"]["code"],
        "permission_denied"
    );
    git(
        &repo,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/other/private",
        ],
    )?;
    assert_eq!(
        query(&link, &select, None).await?["error"]["code"],
        "permission_denied"
    );
    git(
        &repo,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/Owner/Project",
        ],
    )?;
    assert_eq!(query(&link, &select, None).await?["result"], expected);
    let include = tmp.path().join("external-git-config");
    fs::write(
        &include,
        "[remote \"origin\"]\n\turl = https://github.com/Owner/Project\n",
    )?;
    git(&repo, &["config", "--unset-all", "remote.origin.url"])?;
    git(
        &repo,
        &["config", "include.path", include.to_str().unwrap()],
    )?;
    assert_eq!(
        query(&link, &select, None).await?["error"]["code"],
        "permission_denied"
    );
    git(&repo, &["config", "--unset-all", "include.path"])?;
    git(
        &repo,
        &[
            "config",
            "remote.origin.url",
            "https://github.com/Owner/Project",
        ],
    )?;
    store.set_account(
        Service::Github,
        "changed",
        References {
            token_env: "RUCA_FIXTURE_DUMMY".into(),
            gitlab_host: None,
            site_env: None,
            email_env: None,
            cloud_id_env: None,
        },
    )?;
    store.select_account_for(Service::Github, Some("changed"), Some(&repo))?;
    assert_eq!(
        query(&link, &select, None).await?["error"]["code"],
        "permission_denied"
    );
    store.select_account_for(Service::Github, None, Some(&repo))?;
    assert_eq!(query(&link, &select, None).await?["result"], expected);
    let old = tmp.path().join("moved");
    fs::rename(&repo, &old)?;
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-qb", "replacement"])?;
    assert_eq!(
        query(&link, &select, None).await?["error"]["code"],
        "permission_denied"
    );
    fs::remove_dir_all(&repo)?;
    fs::rename(&old, &repo)?;
    store.remove(&repo)?;
    store.add(&repo)?;
    assert_eq!(
        query(&link, &select, None).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
