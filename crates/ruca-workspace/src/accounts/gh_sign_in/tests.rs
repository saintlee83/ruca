use super::*;

/// Whether a request that got this token from `gh` a while ago leads to a new question.
pub(crate) fn forgotten_after(token: &str, request: impl FnOnce()) -> bool {
    answers().0.push(Answer {
        login: None,
        stamp: None,
        at: Instant::now() - Duration::from_secs(31),
        said: Ok(token.to_owned()),
    });
    request();
    let kept = answers();
    kept.0.iter().all(|a| a.said.as_deref() != Ok(token))
}

#[test]
fn gh_is_asked_once_in_a_while_and_after_a_change() {
    let mut answers = Answers(Vec::new());
    let start = Instant::now();
    let changed = |at: u64| Some((SystemTime::UNIX_EPOCH + Duration::from_secs(at), 1));
    let mut asked = 0;
    // What is said now at `at` seconds, if `gh` would answer `reply`.
    let mut get = |answers: &mut Answers, stamp, at: u64, reply: Result<&str, io::ErrorKind>| {
        let said = answers.get(
            None,
            changed(stamp),
            start + Duration::from_secs(at),
            || {
                asked += 1;
                reply.map(str::to_owned).map_err(io::Error::from)
            },
        );
        (said.ok(), asked)
    };
    let token = |text: &str| Some(text.to_owned());
    assert_eq!(get(&mut answers, 1, 0, Ok("one")), (token("one"), 1));
    assert_eq!(get(&mut answers, 1, 299, Ok("two")), (token("one"), 1));
    assert_eq!(get(&mut answers, 1, 300, Ok("two")), (token("two"), 2));
    // Signed in, out or switched in a terminal.
    assert_eq!(get(&mut answers, 2, 301, Ok("three")), (token("three"), 3));

    // GitHub refuses it: not `gh`'s newest answer, which it would only repeat.
    let refuse = |answers: &mut Answers, at| {
        answers.refused("three", start + Duration::from_secs(at));
        answers.refused("another", start + Duration::from_secs(at));
    };
    refuse(&mut answers, 330);
    assert_eq!(get(&mut answers, 2, 330, Ok("four")), (token("three"), 3));
    refuse(&mut answers, 331);
    assert_eq!(get(&mut answers, 2, 331, Ok("four")), (token("four"), 4));

    // A slow moment does not sign out, a change that led to it does.
    let slow = Err(io::ErrorKind::TimedOut);
    assert_eq!(get(&mut answers, 2, 700, slow), (token("four"), 5));
    assert_eq!(get(&mut answers, 3, 701, slow), (None, 6));
    assert_eq!(get(&mut answers, 3, 1000, Ok("five")), (None, 6));
    assert_eq!(get(&mut answers, 3, 1001, Ok("five")), (token("five"), 7));

    // Signed out is looked at sooner than a `gh` that hangs.
    let out = Err(io::ErrorKind::PermissionDenied);
    assert_eq!(get(&mut answers, 4, 1002, out), (None, 8));
    assert_eq!(get(&mut answers, 4, 1031, Ok("six")), (None, 8));
    assert_eq!(get(&mut answers, 4, 1032, Ok("six")), (token("six"), 9));
}

#[test]
fn the_logins_of_github_com_are_read_without_their_tokens() {
    let hosts = "company.ghe.com:\n    user: carol\ngithub.com:\n    users:\n        alice:\n            oauth_token: gho_secret\n        bob:\n        -x y:\n    git_protocol: ssh\n    user: bob\n";
    assert_eq!(logins_in(hosts), ["bob", "alice"]);
    let before_switching = "github.com:\n    oauth_token: gho_secret\n    user: alice\n";
    assert_eq!(logins_in(before_switching), ["alice"]);
    for nothing in ["", "[", "github.com: 1", "github.com:\n    users: []\n"] {
        assert!(logins_in(nothing).is_empty(), "{nothing}");
    }
}

#[test]
fn a_sign_in_counts_once_github_has_taken_it() {
    use crate::github::service_test::serve;
    let check = |status, reply: &str, user: Option<&str>| {
        let used = Used {
            label: "GitHub CLI".into(),
            host: GITHUB.into(),
            user: user.map(str::to_owned),
            token: "s3cret".into(),
        };
        let (result, requests) = serve(vec![(status, reply.to_owned())], |origin| {
            check_at(&format!("{origin}/user"), &used)
        });
        assert!(
            requests[0]
                .headers
                .contains("authorization: bearer s3cret\r\n")
        );
        result.map_err(|e| {
            assert!(!e.to_string().contains("s3cret"));
            e.kind()
        })
    };
    assert_eq!(check(200, r#"{"login":"Alice"}"#, None), Ok(()));
    assert_eq!(check(200, r#"{"login":"Alice"}"#, Some("alice")), Ok(()));
    let denied = Err(io::ErrorKind::PermissionDenied);
    assert_eq!(check(200, r#"{"login":"bob"}"#, Some("alice")), denied);
    assert_eq!(check(401, r#"{"message":"Bad credentials"}"#, None), denied);
    let app = r#"{"message":"Resource not accessible by integration"}"#;
    assert_eq!(check(403, app, None), Ok(()));
    let blocked = r#"{"message":"Sorry. Your account was suspended"}"#;
    let other = Err(io::ErrorKind::Other);
    assert_eq!(check(403, blocked, None), other);
    assert_eq!(check(502, "", None), other);
}

#[cfg(unix)]
mod programs {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// Long enough for the check that macOS makes of a new script.
    const LONG: Duration = Duration::from_secs(90);

    fn install(dir: &Path, script: &str) -> io::Result<PathBuf> {
        fs::create_dir_all(dir)?;
        let gh = dir.join("gh");
        fs::write(&gh, format!("#!/bin/sh\n{script}\n"))?;
        crate::test_program::executable(&gh)?;
        Ok(gh)
    }

    #[test]
    fn npm_runs_the_trusted_unix_wrapper_directly_with_the_reviewed_arguments() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let project = root.join("project");
        let bin = root.join("version manager shims");
        fs::create_dir(&project)?;
        fs::create_dir(&bin)?;
        let node = bin.join("node");
        let npm = bin.join("npm");
        // These programs never contact a registry or run a package.
        fs::write(&node, "#!/bin/sh\nexit 91\n")?;
        fs::write(
            &npm,
            r#"#!/bin/sh
[ "$#" = 4 ] || exit 92
[ "$1" = install ] && [ "$2" = --global ] && [ "$3" = -- ] && [ "$4" = @example/dummy@latest ] || exit 93
[ "$PATH" = "${0%/*}" ] || exit 94
printf 'wrapper'
"#,
        )?;
        for tool in [&npm, &node] {
            crate::test_program::executable(tool)?;
        }
        let folders = [project.clone(), bin.clone()];
        let projects = [project.clone()];
        let (mut cmd, runtime) = npm_from(&folders, &projects, false)?;
        assert_eq!(runtime, node);
        assert_eq!(cmd.get_program(), npm.as_os_str());
        assert_eq!(cmd.get_args().count(), 0);
        let out = cmd
            .current_dir(&root)
            .env("HOME", &root)
            .args(["install", "--global", "--", "@example/dummy@latest"])
            .output()?;
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, b"wrapper");

        // Re-discovering the program must still respect the project list and
        // recheck the target of any changed symlink before starting it.
        assert!(npm_from(&folders, std::slice::from_ref(&bin), false).is_err());
        fs::rename(&npm, project.join("npm"))?;
        std::os::unix::fs::symlink(project.join("npm"), &npm)?;
        assert!(npm_from(&folders, &projects, false).is_err());
        Ok(())
    }

    #[test]
    fn only_a_gh_outside_projects_that_others_cannot_change_is_asked() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let dir = |name: &str| root.join(name);
        let planted = "echo planted";
        install(&dir("project/bin"), planted)?;
        install(&dir("worktree/bin"), planted)?;
        fs::write(dir("worktree/.git"), "gitdir: elsewhere")?;
        install(&dir("open"), planted)?;
        fs::set_permissions(dir("open"), fs::Permissions::from_mode(0o777))?;
        let shared = install(&dir("shared"), planted)?;
        fs::set_permissions(shared, fs::Permissions::from_mode(0o775))?;
        // A link does not lead out of a project, nor into one.
        std::os::unix::fs::symlink(dir("project/bin"), dir("linked"))?;
        let mut folders: Vec<_> = [
            "none",
            "project/bin",
            "worktree/bin",
            "open",
            "shared",
            "linked",
        ]
        .map(dir)
        .into();
        let projects = [dir("project")];
        let missing = ask_gh(&folders[..1], &projects, LONG).unwrap_err();
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
        let unsafe_only = ask_gh(&folders, &projects, LONG).unwrap_err();
        assert_eq!(unsafe_only.kind(), io::ErrorKind::InvalidInput);
        // Its own PATH has no folder of a project, or that others can change, either.
        install(
            &dir("bin"),
            "[ \"$*\" = 'auth token --hostname github.com' ] || exit 2\necho \"$PATH\"",
        )?;
        folders.push(dir("bin"));
        let path = ["shared", "bin"].map(dir);
        assert_eq!(
            ask_gh(&folders, &projects, LONG)?,
            env::join_paths(path).unwrap().into_string().unwrap()
        );
        Ok(())
    }

    #[test]
    fn a_gh_that_gives_no_token_leaves_a_text_that_says_what_to_do() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let ask = |script: &str, wait| {
            install(tmp.path(), script)?;
            let error = ask_gh(&[tmp.path().to_owned()], &[], wait).unwrap_err();
            assert!(!error.to_string().contains("s3cret"), "{error}");
            assert!(
                error
                    .to_string()
                    .ends_with("or set GH_TOKEN or GITHUB_TOKEN")
            );
            io::Result::Ok((error.kind(), error.to_string()))
        };
        let (kind, text) = ask("echo s3cret; echo no login >&2; exit 1", LONG)?;
        assert_eq!(kind, io::ErrorKind::PermissionDenied);
        assert!(text.starts_with("run gh auth login"), "{text}");
        // It asks a question, or waits for a keychain.
        let (kind, text) = ask("echo s3cret; /bin/sleep 600", Duration::from_secs(2))?;
        assert_eq!(kind, io::ErrorKind::TimedOut);
        assert!(text.contains("gh auth status"), "{text}");
        let (kind, _) = ask("echo s3cret; echo s3cret", LONG)?;
        assert_eq!(kind, io::ErrorKind::InvalidInput);
        Ok(())
    }

    #[test]
    fn a_login_is_chosen_for_all_projects_or_one_and_kept_from_paired_devices() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let store = Store::new(root.join("profile"));
        let folders = [root.join("bin")];
        install(&folders[0], "exit 1")?;
        let mut projects = Vec::new();
        for name in ["one", "two"] {
            let path = root.join(name);
            fs::create_dir(&path)?;
            for args in [
                vec!["init", "-q", "-b", "main"],
                vec!["remote", "add", "origin", "https://github.com/acme/app.git"],
            ] {
                crate::git::checked(crate::git::git(&path).args(args).output()?)?;
            }
            projects.push(store.add(&path)?);
        }
        let choose = |user: &str, repo: Option<&Path>| {
            store.choose_gh_login_from(user, repo, &folders, |_| Ok(()))
        };
        let github = || io::Result::Ok(store.accounts()?.remove(&Service::Github).unwrap());
        choose("alice", None)?;
        choose("Alice", Some(&projects[0].path))?;
        let accounts = github()?;
        assert_eq!(accounts.selected.as_deref(), Some("alice"));
        assert_eq!(accounts.names.len(), 1);
        assert_eq!(accounts.repositories[&projects[0].path], "alice");
        assert_eq!(
            label("alice", &accounts.names["alice"]),
            "GitHub CLI · alice"
        );
        let bound = |at: usize| {
            super::super::super::github_primary_binding(&store, &projects[at])
                .map(|found| found.map(|(name, _)| name))
        };
        assert_eq!(bound(0)?.as_deref(), Some("alice"));
        assert_eq!(bound(1)?, None);

        // An account that GitHub does not confirm is neither chosen nor left behind.
        let refused = store.choose_gh_login_from("bob", None, &folders, |_| {
            Err(io::ErrorKind::PermissionDenied.into())
        });
        assert!(refused.is_err());
        // Installed at another place, it is chosen again under the same name.
        let elsewhere = [root.join("elsewhere/bin")];
        let moved = install(&elsewhere[0], "exit 1")?;
        fs::remove_file(folders[0].join("gh"))?;
        store.choose_github_account_from("alice", None, &elsewhere, |login| {
            assert_eq!(login.program()?, moved);
            Ok(())
        })?;
        assert!(
            github()?.names["alice"]
                .github_login
                .as_ref()
                .unwrap()
                .program()?
                == moved
        );
        install(&folders[0], "exit 1")?;
        assert_eq!(github()?.names.len(), 1);
        assert_eq!(github()?.selected.as_deref(), Some("alice"));
        // A name that another account has stays with it.
        let refs = serde_json::json!({"tokenEnv":"BOBS"});
        store.set_account(Service::Github, "bob", serde_json::from_value(refs)?)?;
        choose("bob", None)?;
        assert_eq!(github()?.selected.as_deref(), Some("bob-2"));
        assert_eq!(label("bob", &github()?.names["bob"]), "bob · BOBS");

        // Another host's login is for the projects on it, and none of its requests go to GitHub.
        let company = GhLogin::new("ghe.example", "carol", &folders[0].join("gh"))?;
        store.set_account(Service::Github, "company", References::of_login(company))?;
        let all = store.select_checked(Service::Github, Some("company"), None, |_| Ok(()));
        assert!(all.is_err());
        let here = Some(&*projects[1].path);
        let one = store.select_checked(Service::Github, Some("company"), here, |_| Ok(()));
        assert!(one.is_err());
        assert_eq!(github()?.selected.as_deref(), Some("bob-2"));
        Ok(())
    }
}

#[test]
fn a_stack_never_runs_under_a_different_active_login() {
    let mut expected = crate::accounts::Access::default();
    assert!(same_stack_login(&expected, "").is_err());
    expected.token = Some("first-fixture".into());
    let mismatch = same_stack_login(&expected, "second-fixture")
        .unwrap_err()
        .to_string();
    assert!(mismatch.contains("same GitHub CLI login"));
    assert!(!mismatch.contains("fixture"));
    assert!(same_stack_login(&expected, "first-fixture").is_ok());
}

#[test]
fn npm_windows_detection_skips_shims_and_uses_the_runtime_s_own_cli() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let base = crate::canonical_path(root.path())?;
    let shims = base.join("shims");
    let install = base.join("Node runtime");
    let module = "node_modules/npm/bin/npm-cli.js";
    let script = install.join(module);
    let node = install.join("node.exe");
    for folder in [&shims, &install] {
        fs::create_dir_all(folder.join(module).parent().unwrap())?;
        fs::write(folder.join(module), b"dummy script")?;
        fs::write(folder.join("npm.cmd"), b"never run")?;
    }
    for shim in ["node", "node.cmd", "node.bat", "node.ps1"] {
        fs::write(shims.join(shim), b"never run")?;
    }
    let dirs = [shims.clone(), install.clone()];
    assert!(npm_from(&dirs, &[], true).is_err());
    fs::write(&node, b"dummy node")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&node, fs::Permissions::from_mode(0o700))?;
    }
    // Inspect the actual production command. Nothing here starts an executable.
    let (cmd, runtime) = npm_from(&dirs, &[], true)?;
    assert_eq!(runtime, node);
    assert_eq!(cmd.get_program(), node.as_os_str());
    let actual_script = crate::canonical_path(&script)?;
    assert_eq!(
        cmd.get_args().collect::<Vec<_>>(),
        [actual_script.as_os_str()]
    );
    assert!(npm_from(&dirs, std::slice::from_ref(&install), true).is_err());
    fs::remove_file(&script)?;
    assert!(npm_from(&dirs, &[], true).is_err());
    Ok(())
}

#[test]
fn npm_temp_root_rejects_registered_projects_and_linked_worktrees() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let base = crate::canonical_path(root.path())?;
    let store = Store::new(base.join("profile"));
    let project = base.join("project");
    let linked = base.join("linked");
    for path in [&project, &linked] {
        fs::create_dir_all(path.join("tmp"))?;
    }
    store.add_as(&project, ProjectKind::Folder)?;
    fs::write(linked.join(".git"), "gitdir: somewhere")?;
    for path in [&project, &linked] {
        let temp = path.join("tmp");
        assert!(npm_directory(&store, &temp).is_err());
        assert_eq!(fs::read_dir(temp)?.count(), 0);
    }
    #[cfg(unix)]
    {
        let alias = base.join("alias");
        std::os::unix::fs::symlink(project.join("tmp"), &alias)?;
        assert!(npm_directory(&store, &alias).is_err());
    }
    let cwd = npm_directory(&store, &base)?;
    assert_eq!(cwd.path().parent(), Some(base.as_path()));
    assert_eq!(fs::read_dir(cwd.path())?.count(), 0);
    Ok(())
}
