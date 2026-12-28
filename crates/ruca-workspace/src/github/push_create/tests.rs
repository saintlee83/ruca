//! A fork, `me/app-fork`, whose original project `team/app` is the remote upstream.
use super::*;
use crate::github::service_test::{Request, serve};
use serde_json::json;
use std::path::PathBuf;

struct Project {
    _root: tempfile::TempDir,
    path: PathBuf,
    commit: String,
}

fn git(path: &Path, args: &[&str]) -> String {
    let out = crate::git::git(path)
        .args(["-c", "user.name=Test", "-c", "user.email=t@example.invalid"])
        .args(["-c", "commit.gpgSign=false"])
        .args(args)
        .output()
        .unwrap();
    let out = crate::git::checked(out).unwrap();
    String::from_utf8(out).unwrap().trim_end().to_owned()
}

impl Project {
    /// `feature` is one commit that nobody has. Both remotes are pushed to on this disk.
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("work");
        std::fs::create_dir(&path).unwrap();
        git(&path, &["init", "-q", "-b", "feature"]);
        for (remote, address) in [
            ("origin", "git@github.com:me/app-fork.git"),
            ("upstream", "https://github.com/team/app"),
        ] {
            let bare = root.path().join(format!("{remote}.git"));
            git(&path, &["init", "-q", "--bare", bare.to_str().unwrap()]);
            git(&path, &["remote", "add", remote, address]);
            let key = format!("remote.{remote}.pushurl");
            git(&path, &["config", &key, bare.to_str().unwrap()]);
        }
        git(&path, &["commit", "-q", "--allow-empty", "-m", "Fix it"]);
        let commit = git(&path, &["rev-parse", "HEAD"]);
        Self {
            _root: root,
            path,
            commit,
        }
    }

    fn pushed(&self, remote: &str) -> String {
        let bare = self.path.with_file_name(format!("{remote}.git"));
        git(
            &bare,
            &["for-each-ref", "--format=%(refname) %(objectname)"],
        )
    }

    fn head(&self) -> (u16, String) {
        let sha = &self.commit;
        let found = json!({"ref":"refs/heads/feature","object":{"sha":sha}});
        (200, found.to_string())
    }
}

fn origin(server: &str) -> Repository {
    Repository {
        url: format!("{server}/repos/me/app-fork"),
        token: Some("test".into()),
        fork: None,
    }
}

fn upstream(server: &str) -> Repository {
    let origin = origin(server);
    Repository {
        url: format!("{server}/repos/team/app"),
        fork: Some(origin.url),
        ..origin
    }
}

fn trunk(name: &str) -> (u16, String) {
    (200, json!({"default_branch":name}).to_string())
}

fn missing() -> (u16, String) {
    (404, "{}".into())
}

fn empty() -> (u16, String) {
    (200, "[]".into())
}

const FIELDS: Fields<'_> = Fields {
    title: "Fix it",
    body: "Closes #12",
    base: "trunk",
    draft: false,
    above: None,
};

fn targets(requests: &[Request]) -> Vec<String> {
    let line = |r: &Request| format!("{} {}", r.method, r.target);
    requests.iter().map(line).collect()
}

#[test]
fn a_forks_branch_is_pushed_to_the_fork_and_offered_to_the_original() {
    let project = Project::new();
    let looks = || [trunk("trunk"), empty(), missing()];
    let looked = [
        "GET /repos/team/app",
        "GET /repos/team/app/pulls?state=open&per_page=100&head=me%3Afeature",
        "GET /repos/me/app-fork/git/ref/heads/feature",
    ];
    let (begun, requests) = serve(looks().into(), |server| {
        let upstream = Ok(Some(upstream(server)));
        begin(&project.path, &origin(server), upstream).unwrap()
    });
    // As many as for origin alone.
    assert_eq!(targets(&requests), looked);
    assert_eq!(begun.repo, "team/app");
    assert_eq!(begun.choices, ["team/app", "me/app-fork"]);
    assert_eq!(begun.unread, None);
    let Start::Ready(plan) = begun.start else {
        panic!("nothing is open")
    };
    assert_eq!(
        (&*plan.repo, plan.fork.as_deref()),
        ("team/app", Some("me/app-fork"))
    );
    assert_eq!(
        (&*plan.base, plan.base_remote(), plan.push),
        ("trunk", "upstream", true)
    );

    let mut steps = Vec::from(looks());
    steps.extend([project.head(), (201, json!({"number":9}).to_string())]);
    let (sent, requests) = serve(steps, |server| {
        submit(&project.path, &upstream(server), &plan, FIELDS)
    });
    assert!(matches!(sent, Ok(Submitted::Created(9))));
    let targets = targets(&requests);
    assert_eq!(targets[..3], looked);
    assert_eq!(targets[3], looked[2]);
    assert_eq!(targets[4], "POST /repos/team/app/pulls");
    assert_eq!(
        requests[4].payload,
        json!({"head":"me:feature","base":"trunk","title":"Fix it","body":"Closes #12","draft":false})
    );
    let published = format!("refs/heads/feature {}", project.commit);
    assert_eq!(project.pushed("origin"), published);
    assert_eq!(project.pushed("upstream"), "");
}

#[test]
fn another_repository_than_the_confirmed_one_gets_nothing() {
    let project = Project::new();
    let looks = |base: &str| vec![trunk(base), empty(), missing()];
    let plan = |start| match start {
        Start::Ready(plan) => plan,
        Start::Open(number) => panic!("#{number} is open"),
    };
    let (seen, _) = serve(looks("trunk"), |server| {
        prepare(&project.path, &upstream(server)).unwrap()
    });
    let seen = plan(seen);
    // Upstream is gone, so that only origin is left.
    git(&project.path, &["remote", "remove", "upstream"]);
    let now = Repository::named(&project.path, &seen.repo).unwrap();
    assert!(now.fork.is_none() && now.url.ends_with("/repos/me/app-fork"));
    let (sent, requests) = serve(looks("main"), |server| {
        submit(&project.path, &origin(server), &seen, FIELDS)
    });
    let Ok(Submitted::Changed(now)) = sent else {
        panic!("it was sent")
    };
    assert_eq!((&*now.repo, &now.fork), ("me/app-fork", &None));
    assert!(requests.iter().all(|request| request.method == "GET"));
    // The original project as a push address of origin is not a fork to push to.
    for args in [
        &["add", "upstream", "https://github.com/team/app"][..],
        &[
            "set-url",
            "--push",
            "--add",
            "origin",
            "git@github.com:Team/app.git",
        ],
    ] {
        git(&project.path, &[&["remote"][..], args].concat());
    }
    let (refused, requests) = serve(vec![], |server| {
        let into = [upstream(server), origin(server)];
        into.map(|repository| prepare(&project.path, &repository).err().unwrap())
    });
    for error in refused {
        let error = error.to_string();
        assert!(
            error.starts_with("Git pushes origin to team/app"),
            "{error}"
        );
    }
    assert!(requests.is_empty() && project.pushed("origin").is_empty());
}

#[test]
fn an_upstream_that_cannot_be_read_is_told_and_origin_takes_its_place() {
    let project = Project::new();
    for asked in [true, false] {
        let mut steps = vec![trunk("main"), empty(), missing()];
        if asked {
            steps.insert(0, missing());
        }
        let (begun, requests) = serve(steps, |server| {
            let upstream = match asked {
                true => Ok(Some(upstream(server))),
                false => Err(invalid("The remote upstream is elsewhere.")),
            };
            begin(&project.path, &origin(server), upstream).unwrap()
        });
        assert_eq!(
            targets(&requests).last().unwrap(),
            "GET /repos/me/app-fork/git/ref/heads/feature"
        );
        let why = match asked {
            true => "team/app could not be read. GitHub returned HTTP 404.",
            false => "The remote upstream is elsewhere.",
        };
        assert!(begun.unread.unwrap().starts_with(why));
        assert_eq!(begun.repo, "me/app-fork");
        assert_eq!(begun.choices, ["me/app-fork"]);
        assert!(matches!(begun.start, Start::Ready(plan) if plan.fork.is_none()));
    }
}

#[test]
fn a_fork_of_the_same_owner_is_named_and_not_taken_for_the_original() {
    let of = |repo: &str| {
        json!({"number":4,"title":"x","head":{"ref":"feature","repo":{"full_name":repo}},
            "base":{"ref":"main","repo":{"full_name":"team/app"}}})
    };
    let steps = vec![
        (200, json!([of("team/app")]).to_string()),
        (
            200,
            json!([of("team/app"), of("Team/App-fork")]).to_string(),
        ),
        (201, json!({"number":9}).to_string()),
    ];
    let (_, requests) = serve(steps, |server| {
        let repository = Repository {
            fork: Some(format!("{server}/repos/team/app-fork")),
            ..upstream(server)
        };
        assert_eq!(repository.open_pull("feature").unwrap(), None);
        assert_eq!(repository.open_pull("feature").unwrap(), Some(4));
        assert!(matches!(
            create(&repository, "feature", &FIELDS),
            Ok(Submitted::Created(9))
        ));
    });
    assert_eq!(requests[2].payload["head"], "team:feature");
    assert_eq!(requests[2].payload["head_repo"], "app-fork");
}
