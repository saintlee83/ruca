use super::{search_refs::wire_method, *};
use std::{io::Write, path::PathBuf};

const PROVIDER: &str = "hostedReview.detectProvider";
const SOURCE: &str = "github.repoIssueSource";
const ORIGIN: &str =
    "[remote \"origin\"]\n\turl = https://fixture-user:fixture-token@github.com/MyOrg/Fork.git\n";

struct Fixture {
    home: tempfile::TempDir,
    profile: PathBuf,
    link: PathBuf,
    mobile: PathBuf,
    store: Store,
}
impl Fixture {
    fn new() -> Result<Self> {
        let home = tempdir()?;
        let profile = home.path().join("profile");
        Ok(Self {
            home,
            store: Store::new(profile.clone()),
            link: profile.join("runtime.link"),
            mobile: profile.join("mobile.link"),
            profile,
        })
    }
    fn project(&self, name: &str, config: &str) -> Result<ruca_workspace::Project> {
        let path = self.home.path().join(name);
        let mut options = git2::RepositoryInitOptions::new();
        options.external_template(false).initial_head("main");
        git2::Repository::init_opts(&path, &options)?;
        fs::OpenOptions::new()
            .append(true)
            .open(path.join(".git/config"))?
            .write_all(config.as_bytes())?;
        Ok(self.store.add(&path)?)
    }
    fn start(&self, providers: &[&Path], issues: &[&Path]) -> Result<Host> {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        let home = self.home.path();
        cmd.env("HOME", home)
            .env("XDG_CONFIG_HOME", home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", home.join("empty"))
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", "")
            .env_remove("GH_TOKEN")
            .env_remove("GITHUB_TOKEN")
            .env_remove("GITLAB_TOKEN");
        for path in providers {
            cmd.arg("--share-review-provider").arg(path);
        }
        for path in issues {
            cmd.arg("--share-github-issue-source").arg(path);
        }
        start_command(&self.profile, &self.link, &self.mobile, cmd)
    }
    async fn raw(&self, method: &str, params: Value) -> Result<Value> {
        wire_method(&self.link, Value::Null, method, params).await
    }
}

#[tokio::test]
async fn review_provider_and_issue_preferences_use_only_the_approved_remote_identities()
-> Result<()> {
    let f = Fixture::new()?;
    let repo = f.project(
        "fork",
        &format!("{ORIGIN}\tpushurl = git@github.com:Other/Push.git\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n[remote \"upstream\"]\n\turl = git@github.com:Team/Project.git\n"),
    )?;
    let _host = f.start(&[&repo.path], &[&repo.path])?;
    let id = repo.runtime_id();
    let provider = inspect(
        Offer::read_file(&f.link)?,
        RuntimeRequest::DetectReviewProvider { repo: id.clone() },
    )
    .await?;
    assert_eq!(provider["result"], "github");
    assert!(!provider.to_string().contains("fixture-"));
    for (preference, owner, name) in [
        (None, "Team", "Project"),
        (Some("auto"), "Team", "Project"),
        (Some("upstream"), "Team", "Project"),
        (Some("origin"), "MyOrg", "Fork"),
    ] {
        let reply = inspect(
            Offer::read_file(&f.link)?,
            RuntimeRequest::GithubRepoIssueSource {
                repo: id.clone(),
                preference: preference.map(str::to_owned),
            },
        )
        .await?;
        assert_eq!(
            reply["result"],
            json!({"owner":owner,"repo":name,"host":"github.com"})
        );
        assert!(!reply.to_string().contains("fixture-"));
    }
    for (method, params, error) in [
        (
            SOURCE,
            json!({"repo":id,"repoHostId":"ssh:foreign"}),
            "permission_denied",
        ),
        (
            SOURCE,
            json!({"repo":id,"preference":"mirror"}),
            "invalid_params",
        ),
        (
            SOURCE,
            json!({"repo":id,"url":"https://github.com/Other/Repo"}),
            "invalid_params",
        ),
        (
            PROVIDER,
            json!({"repo":id,"origin":"other"}),
            "invalid_params",
        ),
    ] {
        assert_eq!(f.raw(method, params).await?["error"]["code"], error);
    }
    for method in [PROVIDER, SOURCE] {
        assert_eq!(
            wire_method(&f.mobile, Value::Null, method, json!({"repo":id})).await?["error"]["code"],
            "permission_denied"
        );
    }
    Ok(())
}

#[tokio::test]
async fn forge_grants_do_not_imply_each_other_and_expire_on_registration_or_remote_change()
-> Result<()> {
    let f = Fixture::new()?;
    let review = f.project(
        "review",
        "[remote \"origin\"]\nurl = git@gitlab.com:group/sub/project.git\n",
    )?;
    let issues = f.project("issues", ORIGIN)?;
    let private = f.project("private", ORIGIN)?;
    let _host = f.start(&[&review.path], &[&issues.path])?;
    let review_params = json!({"repo":review.runtime_id()});
    let issue_params = json!({"repo":issues.runtime_id(), "preference":"upstream"});
    assert_eq!(
        f.raw(PROVIDER, review_params.clone()).await?["result"],
        "gitlab"
    );
    assert_eq!(
        f.raw(SOURCE, issue_params.clone()).await?["result"]["repo"],
        "Fork"
    );
    for (method, project) in [
        (SOURCE, &review),
        (PROVIDER, &issues),
        (PROVIDER, &private),
        (SOURCE, &private),
    ] {
        assert_eq!(
            f.raw(method, json!({"repo":project.runtime_id()})).await?["error"]["code"],
            "permission_denied"
        );
    }
    let config = issues.path.join(".git/config");
    let text = fs::read_to_string(&config)?;
    fs::write(&config, text.replace("MyOrg/Fork", "Changed/Repo"))?;
    let rejected = f.raw(SOURCE, issue_params).await?;
    assert_eq!(rejected["error"]["code"], "permission_denied");
    assert!(!rejected.to_string().contains("Changed"));
    f.store.remove(&review.path)?;
    f.store.add(&review.path)?;
    assert_eq!(
        f.raw(PROVIDER, review_params).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[tokio::test]
async fn forge_rejects_ambiguous_and_mapped_urls_and_does_not_guess_private_hosts() -> Result<()> {
    let f = Fixture::new()?;
    let duplicate = f.project(
        "duplicate",
        &format!("{ORIGIN}\turl = git@github.com:Other/Second.git\n"),
    )?;
    let mapped = f.project(
        "mapped",
        &format!("{ORIGIN}[url \"ssh://git@fixture-alias/\"]\n insteadOf = https://github.com/\n"),
    )?;
    let unknown = f.project(
        "unknown",
        "[remote \"origin\"]\nurl = git@private.invalid:Owner/Private.git\n",
    )?;
    let push = f.project(
        "push",
        "[remote \"origin\"]\npushurl = git@github.com:Other/Push.git\n",
    )?;
    let helper = f.project("helper", &format!("{ORIGIN}\tvcs = fixture-helper\n"))?;
    let include = f.project(
        "includes",
        &format!("{ORIGIN}[include]\n\tpath = ./fixture-include\n"),
    )?;
    fs::write(
        include.path.join(".git/fixture-include"),
        "[remote \"upstream\"]\n\turl = git@github.com:Other/Included.git\n",
    )?;
    let roots: [&Path; 6] = [
        &duplicate.path,
        &mapped.path,
        &unknown.path,
        &push.path,
        &helper.path,
        &include.path,
    ];
    let _host = f.start(&roots, &roots)?;
    for project in [&duplicate, &mapped, &push, &helper, &include] {
        for method in [PROVIDER, SOURCE] {
            let reply = f.raw(method, json!({"repo":project.runtime_id()})).await?;
            assert_eq!(reply["error"]["code"], "forge_remote_unavailable");
            assert!(!reply.to_string().contains("fixture-"));
        }
    }
    let p = json!({"repo":unknown.runtime_id()});
    assert_eq!(f.raw(PROVIDER, p.clone()).await?["result"], "unsupported");
    let reply = f.raw(SOURCE, p).await?;
    assert_eq!(reply.get("result"), Some(&Value::Null));
    assert!(!reply.to_string().contains("private.invalid"));
    Ok(())
}

// Windows does not take the home folder from the environment.
#[cfg(unix)]
#[tokio::test]
async fn forge_knows_github_by_a_name_in_the_owners_ssh_configuration() -> Result<()> {
    let f = Fixture::new()?;
    let ssh = f.home.path().join(".ssh");
    fs::create_dir(&ssh)?;
    fs::write(
        ssh.join("config"),
        "Host github-work\n HostName github.com\n",
    )?;
    let project = |name: &str| {
        f.project(
            name,
            &format!("[remote \"origin\"]\n\turl = git@{name}:Team/App.git\n"),
        )
    };
    let (known, unknown) = (project("github-work")?, project("github-home")?);
    let roots: [&Path; 2] = [&known.path, &unknown.path];
    let _host = f.start(&roots, &roots)?;
    for (project, provider, owner) in [
        (&known, "github", json!("Team")),
        (&unknown, "unsupported", Value::Null),
    ] {
        let params = json!({"repo":project.runtime_id()});
        assert_eq!(f.raw(PROVIDER, params.clone()).await?["result"], provider);
        assert_eq!(f.raw(SOURCE, params).await?["result"]["owner"], owner);
    }
    Ok(())
}

#[tokio::test]
async fn forge_rechecks_the_primary_checkout_and_worktree_overrides() -> Result<()> {
    let f = Fixture::new()?;
    let repo = f.project("approved", ORIGIN)?;
    let _host = f.start(&[], &[&repo.path])?;
    let p = json!({"repo":repo.runtime_id()});
    assert_eq!(f.raw(SOURCE, p.clone()).await?["result"]["owner"], "MyOrg");
    let worktree = repo.path.join(".git/config.worktree");
    fs::write(
        &worktree,
        "[remote \"origin\"]\nurl = git@github.com:Other/Override.git\n",
    )?;
    assert_eq!(
        f.raw(SOURCE, p.clone()).await?["error"]["code"],
        "permission_denied"
    );
    fs::remove_file(&worktree)?;
    assert_eq!(f.raw(SOURCE, p.clone()).await?["result"]["owner"], "MyOrg");
    let old = f.home.path().join("old");
    if root_pin::try_move_pinned_root(&repo.path, &old)? {
        let mut options = git2::RepositoryInitOptions::new();
        options.external_template(false).initial_head("main");
        git2::Repository::init_opts(&repo.path, &options)?;
        fs::copy(old.join(".git/config"), repo.path.join(".git/config"))?;
    } else {
        // Windows kept the checkout in place. Replace its registration instead.
        f.store.remove(&repo.path)?;
        f.store.add(&repo.path)?;
    }
    assert_eq!(
        f.raw(SOURCE, p).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
