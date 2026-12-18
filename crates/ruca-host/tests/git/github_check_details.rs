use super::*;
use ruca_workspace::accounts::{References, Service};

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
            github_host: None,
            github_log_host: None,
            github_login: None,
            gitlab_host: None,
            site_env: None,
            email_env: None,
            azure_bearer: false,
            jira_server: None,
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
    if root_pin::try_move_pinned_root(&repo, &old)? {
        fs::create_dir(&repo)?;
        git(&repo, &["init", "-qb", "replacement"])?;
        assert_eq!(
            query(&link, &select, None).await?["error"]["code"],
            "permission_denied"
        );
        fs::remove_dir_all(&repo)?;
        fs::rename(&old, &repo)?;
    }
    store.remove(&repo)?;
    store.add(&repo)?;
    assert_eq!(
        query(&link, &select, None).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[tokio::test]
async fn github_check_list_and_details_have_independent_grants() -> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let repo = tmp.path().join("checkout");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-qb", "main"])?;
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/ruca-fixture/demo",
        ],
    )?;
    let p = Store::new(home.clone()).add(&repo)?.runtime_id();
    let details = home.join("details.link");
    let list = home.join("list.link");
    let mobile = home.join("list.mobile");
    let _details = start_with(
        &home,
        &repo,
        &details,
        &home.join("details.mobile"),
        &["--share-github-check-details"],
    )?;
    let _list = start_with(&home, &repo, &list, &mobile, &["--share-github-checks"])?;
    let call = |path, method, params| {
        super::search_refs::wire_method(path, json!(["caller.orca-cli.v1"]), method, params)
    };
    let good = json!({"repo":p,"prNumber":9});
    let queue = home.join("queue.link");
    let queue_mobile = home.join("queue.mobile");
    let _queue = start_with(
        &home,
        &repo,
        &queue,
        &queue_mobile,
        &["--share-github-merge-queue"],
    )?;
    for link in [&list, &details, &queue_mobile] {
        assert_eq!(
            call(link, "github.prMergeQueueStatus", good.clone()).await?["error"]["code"],
            "permission_denied"
        );
    }
    for method in ["github.prChecks", "github.prCheckDetails"] {
        assert_eq!(
            call(&queue, method, good.clone()).await?["error"]["code"],
            "permission_denied"
        );
    }
    for params in [
        json!({"repo":p,"prNumber":7,"query":"arbitrary"}),
        json!({"repo":p,"prNumber":2_147_483_648u64}),
        json!({"repo":p,"prNumber":7,"headSha":false}),
    ] {
        assert_eq!(
            call(&queue, "github.prMergeQueueStatus", params).await?["error"]["code"],
            "invalid_params"
        );
    }
    let status = inspect(Offer::read_file(&queue)?, ruca_remote::Query::Status).await?;
    let caps = status["result"]["capabilities"].as_array().unwrap();
    assert!(caps.contains(&json!("github.prMergeQueueStatus.v1")));
    assert!(!caps.contains(&json!("github.prChecks.v1")));
    assert!(!caps.contains(&json!("github.prCheckDetails.v1")));
    assert_eq!(
        call(&details, "github.prChecks", good.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        call(&list, "github.prCheckDetails", json!({"repo":p})).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        call(&mobile, "github.prChecks", good).await?["error"]["code"],
        "permission_denied"
    );
    for bad in [
        json!({"repo":p,"prNumber":1,"prRepo":{"owner":"private","repo":"other"}}),
        json!({"repo":"name:private","prNumber":9}),
    ] {
        assert_eq!(
            call(&list, "github.prChecks", bad).await?["error"]["code"],
            "permission_denied"
        );
    }
    for bad in [
        json!({"repo":p,"prNumber":0}),
        json!({"repo":p,"prNumber":3,"headSha":"bad"}),
        json!({"repo":p,"prNumber":7,"userRefresh":"true"}),
    ] {
        assert_eq!(
            call(&list, "github.prChecks", bad).await?["error"]["code"],
            "invalid_params"
        );
    }
    let status = inspect(Offer::read_file(&list)?, ruca_remote::Query::Status).await?;
    let caps = status["result"]["capabilities"].as_array().unwrap();
    assert!(caps.contains(&json!("github.prChecks.v1")));
    assert!(!caps.contains(&json!("github.prCheckDetails.v1")));
    Ok(())
}

#[tokio::test]
async fn work_items_require_the_selected_origin_and_do_not_authorize_files_or_quota() -> Result<()>
{
    use ruca_remote::github_items::{Command as Item, Kind, Request};
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let repo = tmp.path().join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-qb", "main"])?;
    git(
        &repo,
        &["remote", "add", "origin", "git@github.com:owner/repo.git"],
    )?;
    git(
        &repo,
        &[
            "remote",
            "add",
            "upstream",
            "https://github.com/top/project.git",
        ],
    )?;
    let store = Store::new(home.clone());
    let id = store.add(&repo)?.runtime_id();
    let link = home.join("items.link");
    let mobile = home.join("mobile");
    let _host = start_with(&home, &repo, &link, &mobile, &["--share-github-items"])?;
    // A read grant never includes the write capability. Direct wire clients must
    // also fail here, even if they skip the client-side capability negotiation.
    let change = RuntimeRequest::GithubChange(Box::new(ruca_remote::github_change::Request {
        repo: id.clone(),
        request_id: uuid::Uuid::new_v4(),
        command: ruca_remote::github_change::Command::Merge {
            number: 7,
            head: "a".repeat(40),
        },
    }));
    assert!(inspect(Offer::read_file(&link)?, change).await.is_err());
    for credential in [&link, &mobile] {
        for method in [
            "github.uploadAttachment",
            "github.createIssue",
            "github.updateIssue",
            "github.addIssueComment",
            "github.updatePR",
            "github.updatePRState",
            "github.updatePRTitle",
            "github.addPRReviewComment",
            "github.addPRReviewCommentReply",
            "github.mergePR",
            "github.markPRDraft",
            "github.markPRReadyForReview",
            "github.requestPRReviewers",
            "github.removePRReviewers",
            "github.resolveReviewThread",
            "github.setPRCommentReaction",
            "github.setPRFileViewed",
            "github.setPRAutoMerge",
            "github.rerunPRChecks",
            "github.project.updateIssueBySlug",
            "github.project.addIssueCommentBySlug",
            "github.project.updateIssueCommentBySlug",
            "github.project.deleteIssueCommentBySlug",
            "github.project.updatePullRequestBySlug",
        ] {
            let denied = super::search_refs::wire_method(
                credential,
                json!(["caller.orca-cli.v1"]),
                method,
                json!({"repo":id,"number":7,"requestId":uuid::Uuid::new_v4()}),
            )
            .await?;
            assert_eq!(denied["error"]["code"], "permission_denied", "{method}");
        }
    }
    let call = |command| {
        inspect(
            Offer::read_file(&link).unwrap(),
            RuntimeRequest::Github(Box::new(Request {
                repo: id.clone(),
                command,
            })),
        )
    };
    assert_eq!(
        call(Item::Slug {}).await?["result"],
        json!({"owner":"owner","repo":"repo","host":"github.com"})
    );
    assert_eq!(call(Item::Upstream {}).await?["result"]["owner"], "top");
    assert_eq!(
        call(Item::BySlug {
            number: 1,
            kind: Kind::Issue,
            owner: "other".into(),
            owner_repo: "repo".into(),
            host: None
        })
        .await?["error"]["code"],
        "permission_denied"
    );
    for command in [
        Item::Quota {},
        Item::Labels {},
        Item::File {
            pr_number: 1,
            path: "source".into(),
            original: false,
            head_sha: "a".repeat(40),
            offset: 0,
        },
    ] {
        assert!(call(command).await.is_err())
    }
    git(
        &repo,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/other/changed",
        ],
    )?;
    assert_eq!(
        call(Item::Slug {}).await?["error"]["code"],
        "permission_denied"
    );
    git(
        &repo,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/owner/repo.git",
        ],
    )?;
    store.remove(&repo)?;
    store.add(&repo)?;
    assert_eq!(
        call(Item::Slug {}).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
