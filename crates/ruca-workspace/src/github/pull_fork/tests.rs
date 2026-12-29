//! Ada's fork `ada/app` of `team/app`, whose pull request 7 is made into a workspace. SSH is played
//! by a shell that runs what GitHub would in a folder here, so every address is a real one.
use super::*;
use crate::{
    github::{pull_details::Revision, service_test::serve},
    index::remote::{Bring, Online, Operation, force, push_destination, transfer, transfer_online},
};
use serde_json::json;
use std::path::PathBuf;

const PUSH: Operation = Operation::Push {
    force_with_lease: false,
};

fn git(path: &Path, args: &[&str]) -> String {
    let out = crate::git::git(path).args(args).output().unwrap();
    let out = crate::git::checked(out).unwrap();
    String::from_utf8(out).unwrap().trim_end().to_owned()
}

struct Project {
    root: tempfile::TempDir,
    /// The project's folder and the workspace, on the branch `pr-7-fix`.
    repo: PathBuf,
    path: PathBuf,
    head: String,
}

impl Project {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let at = crate::canonical_path(root.path()).unwrap();
        let (repo, path) = (at.join("repo"), at.join("workspace"));
        for bare in ["team/app.git", "ada/app.git"] {
            let bare = at.join("github").join(bare);
            std::fs::create_dir_all(&bare).unwrap();
            git(&bare, &["init", "-q", "--bare", "-b", "main"]);
        }
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        let github = at.join("github");
        let ssh = format!("sh -c 'cd \"{}\" && eval \"$2\"' ssh", github.display());
        for (key, value) in [
            ("user.name", "Test"),
            ("user.email", "t@example.invalid"),
            ("commit.gpgSign", "false"),
            ("core.hooksPath", ".git/hooks"),
            ("ssh.variant", "simple"),
            ("core.sshCommand", &ssh),
        ] {
            git(&repo, &["config", key, value]);
        }
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "base"]);
        let origin = "git@github.com:team/app.git";
        git(&repo, &["remote", "add", "origin", origin]);
        git(&repo, &["push", "-q", "origin", "main"]);
        git(&repo, &["switch", "-q", "--detach"]);
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "Ada's"]);
        let head = git(&repo, &["rev-parse", "HEAD"]);
        let ada = github.join("ada/app.git");
        let to = "HEAD:refs/heads/patch-1";
        git(&repo, &["push", "-q", ada.to_str().unwrap(), to]);
        git(&repo, &["switch", "-q", "main"]);
        let add = ["worktree", "add", "-q", "-b", "pr-7-fix"];
        git(
            &repo,
            &[&add[..], &[path.to_str().unwrap(), &head]].concat(),
        );
        Self {
            root,
            repo,
            path,
            head,
        }
    }

    fn bare(&self, name: &str) -> PathBuf {
        self.root.path().join("github").join(name)
    }

    fn there(&self) -> String {
        git(&self.bare("ada/app.git"), &["rev-parse", "patch-1"])
    }

    fn commit(&self, message: &str) -> String {
        git(
            &self.path,
            &["commit", "-q", "--allow-empty", "-m", message],
        );
        git(&self.path, &["rev-parse", "HEAD"])
    }

    /// As GitHub describes the pull request.
    fn item(&self) -> Value {
        json!({"id": 42, "number": 7, "title": "Fix", "state": "open", "merged_at": null,
            "maintainer_can_modify": true,
            "head": {"ref": "patch-1", "sha": self.head, "repo": {"full_name": "ada/app",
                "clone_url": "https://github.com/ada/app.git",
                "ssh_url": "git@github.com:ada/app.git"}},
            "base": {"ref": "main", "sha": "b".repeat(40), "repo": {"full_name": "team/app"}}})
    }

    fn of(&self, item: Value) -> io::Result<Option<Fork>> {
        self.of_until(item, &Online::default())
    }

    fn of_until(&self, item: Value, online: &Online) -> io::Result<Option<Fork>> {
        let header = Header {
            revision: Revision::from_item("team/app", 7, &item).unwrap(),
            item,
            access: None,
        };
        Fork::of(&self.path, &header, online)
    }

    fn connected() -> Self {
        let project = Self::new();
        let fork = project.of(project.item()).unwrap().unwrap();
        let profile = project.root.path().join("profile");
        fork.connect(&profile, &project.path, "pr-7-fix").unwrap();
        project
    }

    fn status(&self) -> String {
        git(&self.path, &["status", "--short", "--branch"])
    }
}

/// `call` with a GitHub that answers in this way, and what it was asked.
fn with<T>(replies: Vec<Value>, call: impl FnOnce() -> T) -> (T, Vec<String>) {
    let replies = replies.iter().map(|reply| (200, reply.to_string()));
    let (done, requests) = serve(replies.collect(), |server| {
        SERVER.set(server.to_owned());
        let done = call();
        SERVER.take();
        done
    });
    let asked = requests
        .iter()
        .map(|r| format!("{} {}", r.method, r.target));
    (done, asked.collect())
}

#[test]
fn the_workspace_pushes_to_the_contributors_branch_and_pulls_from_it() {
    let project = Project::connected();
    let path = &*project.path;
    // Nothing was fetched for it.
    assert_eq!(project.status(), "## pr-7-fix...pr-7-ada/patch-1");
    let to = push_destination(path).unwrap();
    assert_eq!((&*to.remote, &*to.target), ("pr-7-ada", "patch-1"));
    assert_eq!(to.repository.as_deref(), Some("ada/app"));
    assert_eq!(to.pull.as_deref(), Some("team/app#7"));
    assert!(to.elsewhere && to.asks(path));

    let first = project.commit("mine");
    assert_eq!(project.status(), "## pr-7-fix...pr-7-ada/patch-1 [ahead 1]");
    let (done, asked) = with(vec![project.item()], || transfer(path, PUSH, None, None));
    done.unwrap();
    assert_eq!(asked, ["GET /repos/team/app/pulls/7"]);
    assert_eq!(project.there(), first);
    let team = git(
        &project.bare("team/app.git"),
        &["for-each-ref", "--format=%(refname)"],
    );
    assert_eq!(team, "refs/heads/main");
    assert_eq!(project.status(), "## pr-7-fix...pr-7-ada/patch-1");

    // Git in a terminal does the same once the user agreed, and the project's folder has no part
    // in it.
    let second = project.commit("by hand");
    git(
        path,
        &["push", "-q", "--dry-run", "pr-7-ada", "HEAD:patch-1"],
    );
    for how in ["simple", "upstream", "current", "matching"] {
        let how = format!("push.default={how}");
        for remote in [&[][..], &["pr-7-ada"]] {
            let push = [&["-c", &how, "push"][..], remote].concat();
            let out = crate::git::git(path).args(push).output().unwrap();
            let said = String::from_utf8_lossy(&out.stderr);
            assert!(said.contains("agree-in-ruca-first/pr-7-fix"), "{said}");
            assert_eq!(project.there(), first);
        }
    }
    to.agree(path);
    git(path, &["push", "-q"]);
    assert_eq!(project.there(), second);
    git(&project.repo, &["push", "-q", "pr-7-ada"]);
    assert_eq!(project.there(), second);

    // Ada goes on.
    let ada = project.bare("ada/app.git");
    let tree = format!("{second}^{{tree}}");
    let who = [
        "-c",
        "user.name=Ada",
        "-c",
        "user.email=ada@example.invalid",
    ];
    let args = ["commit-tree", &tree, "-p", &second, "-m", "more"];
    let theirs = git(&ada, &[&who[..], &args].concat());
    git(&ada, &["update-ref", "refs/heads/patch-1", &theirs]);
    transfer(path, Operation::Fetch, None, None).unwrap();
    assert_eq!(
        project.status(),
        "## pr-7-fix...pr-7-ada/patch-1 [behind 1]"
    );
    transfer(path, Operation::Update(Bring::Configured), None, None).unwrap();
    assert_eq!(git(path, &["rev-parse", "HEAD"]), theirs);
}

#[test]
fn an_answer_does_not_go_for_a_later_branch_of_the_same_name() {
    let project = Project::connected();
    let path = &*project.path;
    let place = || push_destination(path).unwrap();
    let push = || git(path, &["config", "remote.pr-7-ada.push"]);
    place().agree(path);
    assert_eq!(push(), "refs/heads/pr-7-fix:refs/heads/patch-1");
    // The branch was deleted by a tool that leaves its settings, and is made again.
    let fork = project.of(project.item()).unwrap().unwrap();
    let profile = project.root.path().join("profile");
    fork.connect(&profile, path, "pr-7-fix").unwrap();
    assert_eq!(place().remote, "pr-7-ada");
    assert!(place().asks(path));
    assert!(push().starts_with(ASKS));

    // Nor does it go for another pull request from the same branch.
    place().agree(path);
    assert!(!place().asks(path));
    git(path, &["config", "remote.pr-7-ada.rucaPull", "team/app#9"]);
    assert!(place().asks(path));
}

#[test]
fn a_pull_takes_the_very_branch_that_was_named() {
    let project = Project::new();
    let path = &*project.path;
    let ada = project.bare("ada/app.git");
    git(&ada, &["branch", "+patch", "patch-1"]);
    // Git takes a plus in front of a name for a forced fetch of the branch without it.
    git(&ada, &["branch", "patch", "patch-1^"]);
    git(&ada, &["branch", "-D", "patch-1"]);
    let mut item = project.item();
    item["head"]["ref"] = "+patch".into();
    let fork = project.of(item).unwrap().unwrap();
    let profile = project.root.path().join("profile");
    fork.connect(&profile, path, "pr-7-fix").unwrap();
    git(path, &["reset", "-q", "--hard", "HEAD^"]);
    transfer(path, Operation::Pull { ff_only: true }, None, None).unwrap();
    assert_eq!(git(path, &["rev-parse", "HEAD"]), project.head);
}

#[test]
fn the_user_agrees_once_until_the_place_changes() {
    let project = Project::connected();
    let path = &*project.path;
    let place = || push_destination(path).unwrap();
    place().agree(path);
    assert!(place().elsewhere && !place().asks(path));
    let saved = git(path, &["config", "branch.pr-7-fix.rucaPushTo"]);
    assert_eq!(saved.len(), 64);
    git(
        path,
        &["config", "branch.pr-7-fix.merge", "refs/heads/other"],
    );
    assert!(place().asks(path));
    git(
        path,
        &["config", "branch.pr-7-fix.merge", "refs/heads/patch-1"],
    );
    assert!(!place().asks(path));
    let other = [
        "remote",
        "set-url",
        "pr-7-ada",
        "git@github.com:eve/app.git",
    ];
    git(path, &other);
    assert!(place().asks(path));

    // Somebody's default branch is asked about each time.
    git(
        path,
        &["remote", "add", "bob", "git@github.com:bob/app.git"],
    );
    git(path, &["config", "--unset", "branch.pr-7-fix.pushRemote"]);
    for (merge, again) in [("main", true), ("topic", false)] {
        git(path, &["config", "branch.pr-7-fix.remote", "bob"]);
        let merge = format!("refs/heads/{merge}");
        git(path, &["config", "branch.pr-7-fix.merge", &merge]);
        assert!(place().asks(path));
        place().agree(path);
        assert_eq!(place().asks(path), again);
    }
}

#[test]
fn nothing_of_the_users_is_changed_for_the_remote() {
    let project = Project::new();
    let path = &*project.path;
    let fork = project.of(project.item()).unwrap().unwrap();
    let profile = project.root.path().join("profile");
    let mine = "git@github.com:me/mine.git";
    git(path, &["remote", "add", "pr-7-ada", mine]);
    fork.connect(&profile, path, "pr-7-fix").unwrap();
    assert_eq!(git(path, &["remote", "get-url", "pr-7-ada"]), mine);
    let tracked = || git(path, &["rev-parse", "--abbrev-ref", "@{upstream}"]);
    assert_eq!(tracked(), "pr-7-ada-2/patch-1");
    // A second time it is the same one, and another workspace gets its own.
    fork.connect(&profile, path, "pr-7-fix").unwrap();
    assert_eq!(tracked(), "pr-7-ada-2/patch-1");
    fork.connect(&profile, path, "main").unwrap();
    assert_eq!(git(path, &["config", "branch.main.remote"]), "pr-7-ada-3");

    // A branch that has settings already keeps them.
    git(path, &["branch", "mine"]);
    git(path, &["config", "branch.mine.merge", "refs/heads/else"]);
    let settings = || git(path, &["config", "--local", "--list"]);
    let before = settings();
    let refused = fork.connect(&profile, path, "mine").unwrap_err();
    assert!(refused.to_string().contains("branch.mine.merge"));
    assert_eq!(settings(), before);
    // Neither does one stay half done.
    git(path, &["branch", "half"]);
    let gone = Fork {
        head: "c".repeat(40),
        ..fork
    };
    gone.connect(&profile, path, "half").unwrap_err();
    assert_eq!(settings(), before);
}

#[test]
fn a_users_https_address_is_answered_by_one_without_a_password() {
    let project = Project::new();
    let path = &*project.path;
    let origin = "https://me:ghp_secret@github.com/team/app.git";
    git(path, &["remote", "set-url", "origin", origin]);
    let fork = project.of(project.item()).unwrap().unwrap();
    let profile = project.root.path().join("profile");
    fork.connect(&profile, path, "pr-7-fix").unwrap();
    assert_eq!(
        git(path, &["config", "remote.pr-7-ada.url"]),
        "https://github.com/ada/app.git"
    );
    let ours = ["config", "--get-regexp", "^(remote\\.pr-7|branch\\.pr-7)"];
    assert!(!git(path, &ours).contains("secret"));

    for (address, start) in [
        ("git@github.com:team/app.git", Some("git@github.com:")),
        // SSH keeps the host, by which the user's configuration chooses the key.
        (
            "ssh://git@ssh.github.com:443/team/app.git",
            Some("ssh://git@ssh.github.com:443/"),
        ),
        (
            "ssh://me:secret@github.com/team/app",
            Some("git@github.com:"),
        ),
        ("git://github.com/team/app", Some("https://github.com/")),
        ("https://evil.example/team/app.git", None),
        ("ext::sh -c github.com:team/app", None),
    ] {
        assert_eq!(start_of(address).as_deref(), start, "{address}");
    }
}

#[test]
fn only_a_fork_that_the_user_may_change_becomes_the_place() {
    let project = Project::new();
    let mut item = project.item();
    item["head"]["repo"]["full_name"] = "Team/App".into();
    item["head"]["repo"]["clone_url"] = "https://github.com/Team/App.git".into();
    item["head"]["repo"]["ssh_url"] = "git@github.com:Team/App.git".into();
    assert_eq!(project.of(item).unwrap(), None);

    // Without the author's leave it has to be the user's own, by the sign-in or by origin.
    let mut closed = project.item();
    closed["maintainer_can_modify"] = false.into();
    let of = |login: &str| {
        let user = json!({"id": 1, "login": login});
        let (found, asked) = with(vec![user], || project.of(closed.clone()));
        assert_eq!(asked, ["GET /user"]);
        found
    };
    assert!(of("Ada").unwrap().is_some());
    let refused = of("me").unwrap_err().to_string();
    assert!(refused.contains("does not allow edits"), "{refused}");
    let own = "git@github.com:Ada/App.git";
    git(&project.path, &["remote", "set-url", "origin", own]);
    assert!(project.of(closed).unwrap().is_some());

    for (at, value) in [
        ("/head/ref", json!("--force")),
        ("/head/ref", json!("a:refs/heads/main")),
        ("/head/ref", json!("+a")),
        ("/head/ref", json!("a b")),
        ("/head/ref", json!("*")),
        ("/head/ref", json!("HEAD")),
        ("/head/ref", json!("a\nb")),
        ("/head/ref", json!(null)),
        ("/head/repo/full_name", json!("--upload-pack/app")),
        ("/head/repo/full_name", json!("ada/../app")),
        ("/head/repo/full_name", json!("eve/app")),
        (
            "/head/repo/clone_url",
            json!("https://evil.example/ada/app.git"),
        ),
        ("/head/repo/ssh_url", json!("ext::sh -c x")),
        ("/head/repo", json!(null)),
        ("/state", json!("closed")),
        ("/merged_at", json!("2026-01-01T00:00:00Z")),
    ] {
        let mut item = project.item();
        *item.pointer_mut(at).unwrap() = value.clone();
        // A plus is no more than a letter of the name behind `refs/heads/`.
        assert_eq!(project.of(item).is_ok(), value == "+a", "{at} {value}");
    }
}

#[test]
fn a_question_that_github_does_not_answer_ends_with_the_stop() {
    use std::{thread, time::Instant};
    let project = Project::connected();
    project.commit("mine");
    let there = project.there();
    let mut closed = project.item();
    closed["maintainer_can_modify"] = false.into();
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    SERVER.set(format!("http://{}", silent.local_addr().unwrap()));
    let stopped = |ask: &dyn Fn(&Online) -> io::Result<()>| {
        let online = Online::default();
        let (silent, stops) = (&silent, &online);
        let error = thread::scope(|scope| {
            let call = scope.spawn(move || {
                let call = silent.accept().unwrap();
                assert!(stops.work().is_some_and(|work| work.stops()));
                stops.stop();
                call
            });
            let began = Instant::now();
            let error = ask(&online).unwrap_err();
            assert!(began.elapsed().as_secs() < 20, "{error}");
            drop(call.join().unwrap());
            error
        });
        assert_eq!(error.kind(), io::ErrorKind::Interrupted, "{error}");
        assert!(online.work().is_none());
        error.to_string()
    };
    stopped(&|online| project.of_until(closed.clone(), online).map(drop));
    let push = |online: &Online| transfer_online(&project.path, PUSH, None, None, Some(online));
    for push in [
        &|online: &Online| push(online).map(drop) as io::Result<()>,
        &|online: &Online| force::plan(&project.path, online).map(drop),
    ] as [&dyn Fn(&Online) -> io::Result<()>; 2]
    {
        assert_eq!(
            stopped(push),
            "The push was stopped before it began. Nothing was pushed."
        );
    }
    SERVER.take();
    assert_eq!(project.there(), there);
}

#[test]
fn a_pull_request_that_is_not_what_it_was_gets_nothing() {
    let project = Project::connected();
    let path = &*project.path;
    let mine = project.commit("mine");
    let user = json!({"id": 1, "login": "me"});
    let renamed = json!({"full_name": "ada/app2", "clone_url": "https://github.com/ada/app2.git",
        "ssh_url": "git@github.com:ada/app2.git"});
    for (at, value, told) in [
        ("/merged_at", json!("2026-01-01T00:00:00Z"), "was merged"),
        ("/state", json!("closed"), "was closed"),
        ("/head/repo", json!(null), "was deleted, or you may not"),
        (
            "/head/repo",
            renamed,
            "git remote set-url pr-7-ada git@github.com:ada/app2.git",
        ),
        ("/head/ref", json!("patch-2"), "is patch-2, and not patch-1"),
        ("/maintainer_can_modify", json!(false), "does not allow"),
    ] {
        let mut item = project.item();
        *item.pointer_mut(at).unwrap() = value;
        let forced = Operation::Push {
            force_with_lease: true,
        };
        // Only then it has to be asked whose fork it is.
        let mut replies = vec![item.clone()];
        replies.extend((at == "/maintainer_can_modify").then(|| user.clone()));
        let force = || {
            let ask = || force::plan(path, &Online::default()).map(drop);
            with(replies.clone(), ask).0
        };
        let push = |operation| {
            let push = || transfer(path, operation, None, None).map(drop);
            with(replies.clone(), push).0
        };
        for refused in [push(PUSH), push(forced), force()] {
            let refused = refused.unwrap_err().to_string();
            assert!(refused.contains(told), "{refused}");
            assert!(refused.contains("Nothing was pushed"), "{refused}");
            assert!(refused.contains("git push origin HEAD"), "{refused}");
        }
        assert_eq!(project.there(), project.head);
        assert_eq!(git(path, &["rev-parse", "HEAD"]), mine);
    }
    // Another branch of the fork is not the pull request's, nor is a GitHub that does not answer
    // a yes.
    let other = || transfer(path, PUSH, Some("pr-7-ada"), Some("main"));
    let (refused, _) = with(vec![project.item()], other);
    let refused = refused.err().unwrap().to_string();
    assert!(refused.contains("is patch-1, and not main"), "{refused}");
    let refused = transfer(path, PUSH, None, None).err().unwrap().to_string();
    assert!(refused.contains("could not ask GitHub"), "{refused}");
    // The address was turned to somebody else since.
    let other = ["config", "remote.pr-7-ada.pushurl"];
    git(
        path,
        &[&other[..], &["git@github.com:eve/app.git"]].concat(),
    );
    let push = || transfer(path, PUSH, None, None);
    let refused = with(vec![project.item()], push).0.err().unwrap();
    assert!(refused.to_string().contains("comes from ada/app now"));
    for address in ["http://github.com/ada/app", "https://evil.example/ada/app"] {
        git(path, &[&other[..], &[address]].concat());
        let refused = transfer(path, PUSH, None, None).err().unwrap().to_string();
        assert!(
            refused.contains("not one HTTPS or SSH address"),
            "{refused}"
        );
    }
}

#[test]
fn a_refusal_and_a_missing_fork_say_what_to_do() {
    let project = Project::connected();
    let path = &*project.path;
    project.commit("mine");
    let ada = project.bare("ada/app.git");
    // A server that takes nothing from this user.
    git(&ada, &["config", "receive.hideRefs", "refs/heads"]);
    let push = || transfer(path, PUSH, None, None);
    let refused = with(vec![project.item()], push).0.err().unwrap();
    let refused = refused.to_string();
    assert!(refused.contains("may write to team/app"), "{refused}");
    assert!(refused.contains("git push origin HEAD"), "{refused}");
    assert_eq!(project.there(), project.head);

    std::fs::rename(&ada, ada.with_file_name("gone.git")).unwrap();
    let mut item = project.item();
    item["head"]["repo"] = json!(null);
    for operation in [
        Operation::Fetch,
        Operation::Pull { ff_only: false },
        Operation::Update(Bring::Configured),
    ] {
        let fetch = || transfer(path, operation, None, None);
        let refused = with(vec![item.clone()], fetch).0.err().unwrap();
        let refused = refused.to_string();
        assert!(refused.contains("was deleted"), "{refused}");
        assert!(refused.contains("Nothing was fetched"), "{refused}");
    }
    // Where GitHub knows of no change, Git's own reason stays.
    let fetch = || transfer(path, Operation::Fetch, None, None);
    let refused = with(vec![project.item()], fetch).0.err().unwrap();
    assert!(
        refused
            .to_string()
            .starts_with("There is no such repository")
    );
    // A fork that is gone does not break this for the others.
    git(path, &["fetch", "-q", "--all"]);
}

/// All refs on the server but the pull request's, with where they are.
fn others(project: &Project) -> String {
    let refs = ["for-each-ref", "--format=%(refname) %(objectname)"];
    let repos = ["team/app.git", "ada/app.git", "eve/app.git"];
    let refs = repos.map(|name| format!("{name}\n{}\n", git(&project.bare(name), &refs)));
    refs.concat().replace(&project.there(), "")
}

#[test]
fn no_setting_leads_a_push_to_anything_but_the_branch() {
    let project = Project::connected();
    let path = &*project.path;
    let eve = project.bare("eve/app.git");
    std::fs::create_dir_all(&eve).unwrap();
    git(&eve, &["init", "-q", "--bare", "-b", "main"]);
    git(path, &["tag", "-a", "v1", "-m", "v1", "main"]);
    let before = others(&project);
    let to_eve = "git@github.com:eve/app.git";
    let ada = "git@github.com:ada/app.git";
    // Whether GitHub is asked, and whether the push goes on.
    for (key, value, asked, pushed) in [
        ("push.default", "matching", true, true),
        ("push.followTags", "true", true, true),
        ("remote.pr-7-ada.push", "+refs/*:refs/*", true, true),
        ("remote.pr-7-ada.mirror", "true", true, false),
        ("remote.pr-7-ada.pushurl", to_eve, true, false),
        ("remote.pr-7-ada.pushurl", "ext::sh -c x", false, false),
        ("remote.pr-7-ada.pushurl", "/tmp/ada/app.git", false, false),
        ("remote.pr-7-ada.vcs", "ext", false, false),
        (
            "url.git@github.com:eve/.insteadOf",
            "git@github.com:ada/",
            true,
            false,
        ),
        (
            "url.git@github.com:eve/.pushInsteadOf",
            "git@github.com:ada/",
            true,
            false,
        ),
        (
            "url.file:///x/.pushInsteadOf",
            "git@github.com:ada/",
            false,
            false,
        ),
    ] {
        let (there, mine) = (project.there(), project.commit(key));
        let old = git(path, &["config", "--get", "--default", "", key]);
        git(path, &["config", key, value]);
        let push = || transfer(path, PUSH, None, None);
        let done = match asked {
            true => with(vec![project.item()], push).0,
            false => push(),
        };
        assert_eq!(done.is_ok(), pushed, "{key} {:?}", done.err());
        let now = if pushed { mine } else { there };
        assert_eq!(project.there(), now, "{key}");
        assert_eq!(others(&project), before, "{key}");
        match &*old {
            "" => git(path, &["config", "--unset", key]),
            old => git(path, &["config", key, old]),
        };
    }
    // Two places at once.
    for address in [ada, to_eve] {
        git(
            path,
            &["config", "--add", "remote.pr-7-ada.pushurl", address],
        );
    }
    assert!(transfer(path, PUSH, None, None).is_err());
    assert_eq!(others(&project), before);
}

#[test]
fn two_workspaces_and_a_rewritten_branch_lose_no_commit_of_anybody() {
    let project = Project::connected();
    let path = &*project.path;
    let second = path.with_file_name("second");
    let add = ["worktree", "add", "-q", "-b", "pr-7-again"];
    let to = [second.to_str().unwrap(), &project.head];
    git(&project.repo, &[&add[..], &to].concat());
    let fork = project.of(project.item()).unwrap().unwrap();
    let profile = project.root.path().join("profile");
    fork.connect(&profile, &second, "pr-7-again").unwrap();
    // The answer in one workspace is not one for the other.
    push_destination(path).unwrap().agree(path);
    let to = push_destination(&second).unwrap();
    assert_eq!(to.remote, "pr-7-ada-2");
    assert!(to.asks(&second));

    let first = project.commit("first");
    let push = |at: &Path| {
        let push = || transfer(at, PUSH, None, None).map(drop);
        with(vec![project.item()], push).0
    };
    push(path).unwrap();
    let plan = || force::plan(path, &Online::default());
    let plan = with(vec![project.item()], plan).0.unwrap();
    assert_eq!(plan.pull.as_deref(), Some("team/app#7"));
    git(&second, &["commit", "-q", "--allow-empty", "-m", "second"]);
    push(&second).unwrap_err();
    assert_eq!(project.there(), first);

    // Ada rewrites her branch.
    let ada = project.bare("ada/app.git");
    let tree = format!("{first}^{{tree}}");
    let who = [
        "-c",
        "user.name=Ada",
        "-c",
        "user.email=ada@example.invalid",
    ];
    let args = ["commit-tree", &tree, "-p", "main", "-m", "again"];
    git(
        &ada,
        &["fetch", "-q", project.repo.to_str().unwrap(), "main:main"],
    );
    let theirs = git(&ada, &[&who[..], &args].concat());
    git(&ada, &["update-ref", "refs/heads/patch-1", &theirs]);
    push(path).unwrap_err();
    transfer(path, Operation::Fetch, None, None).unwrap();
    assert!(project.status().ends_with("[ahead 2, behind 1]"));
    let plan = || force::plan(path, &Online::default()).map(drop);
    let refused = with(vec![project.item()], plan).0.unwrap_err();
    assert!(refused.to_string().contains("someone else"), "{refused}");
    assert_eq!(project.there(), theirs);
}
