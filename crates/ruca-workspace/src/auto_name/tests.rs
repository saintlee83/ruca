use super::*;
use crate::{lineage::CreationSource, workspace_meta::Patch};
use std::{collections::BTreeSet, fs, process::Command};

fn git(path: &Path, args: &[&str]) -> io::Result<()> {
    let out = Command::new("git")
        .current_dir(path)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", path.join("fixture-config-missing"))
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()?;
    if !out.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&out.stderr).into_owned(),
        ));
    }
    Ok(())
}

struct Fixture {
    _temp: tempfile::TempDir,
    store: Store,
    project: Project,
    tree: Workspace,
    registration: String,
}
impl Fixture {
    fn new() -> io::Result<Self> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("root");
        fs::create_dir(&root)?;
        git(&root, &["init", "-q", "-b", "main"])?;
        git(&root, &["commit", "-qm", "base", "--allow-empty"])?;
        let store = Store::new(temp.path().join("profile"));
        let project = store.add_as(&root, ProjectKind::Git)?;
        let tree = store.create_named_automatically(&project, None, None, &BTreeSet::new())?;
        let registration = store.grant_repo_settings(&project)?;
        Ok(Self {
            _temp: temp,
            store,
            project,
            tree,
            registration,
        })
    }
    fn target(&self) -> io::Result<Target> {
        Target::capture(
            &self.store,
            &self.project,
            &self.tree.path,
            &self.registration,
        )
    }
}

#[test]
fn an_automatic_origin_survives_recording_its_creator_and_restart() -> io::Result<()> {
    let f = Fixture::new()?;
    let origin = Checkout::read(&f.project.path, &f.tree.path)?;
    f.store
        .record_workspace_creation(&f.project, &f.tree, &origin, CreationSource::Cli)?;
    let target = f.target()?;
    assert_eq!(Some(target.original()), f.tree.branch.as_deref());
    assert_eq!(target.state(&f.store)?, State::Pending);
    assert!(target.failed(&f.store)?);
    let reopened = Store::new(f.store.profile_dir().to_owned());
    assert_eq!(f.target()?.state(&reopened)?, State::Failed);
    assert!(target.dismiss(&reopened)?);
    assert!(target.dismiss(&f.store)?);
    assert_eq!(f.target()?.state(&f.store)?, State::Dismissed);
    assert_eq!(
        target.publish(&reopened, "fix-queue", || panic!("dismissed"))?,
        None
    );
    let details = f
        .store
        .workspace_details(&f.project, std::slice::from_ref(&f.tree))?;
    assert_eq!(
        details[&f.tree.path].creation.unwrap().source,
        CreationSource::Cli
    );
    Ok(())
}

#[test]
fn a_chosen_creature_name_or_reused_checkout_never_inherits_a_grant() -> io::Result<()> {
    let f = Fixture::new()?;
    let target = f.target()?;
    let old = target.original();
    let path = f.tree.path.to_str().unwrap();
    git(&f.project.path, &["worktree", "remove", path])?;
    git(&f.project.path, &["worktree", "add", path, old])?;
    let replacement = Checkout::read(&f.project.path, &f.tree.path)?;
    f.store
        .record_workspace_creation(&f.project, &f.tree, &replacement, CreationSource::Cli)?;
    assert!(retired_names::generated_name(old));
    assert!(f.target().is_err());
    assert!(target.state(&f.store).is_err());
    assert!(target.dismiss(&f.store).is_err());
    assert!(
        target
            .publish(&f.store, "fix-editor", || panic!("reused path"))
            .is_err()
    );
    assert!(Target::capture(&f.store, &f.project, &f.project.path, &f.registration).is_err());
    Ok(())
}

#[test]
fn preserve_user_titles_and_require_inspection_after_interrupted_publication() -> io::Result<()> {
    let f = Fixture::new()?;
    let target = f.target()?;
    f.store.workspace_metadata(
        &f.project,
        &f.tree,
        Patch {
            name: Some("Owner title".into()),
            ..Default::default()
        },
    )?;
    assert_eq!(
        target.publish(&f.store, "update-picker", || panic!("manual title"))?,
        None
    );
    assert_eq!(
        f.store.project_metadata(&f.project)?[&f.tree.path]
            .name
            .as_deref(),
        Some("Owner title")
    );
    let f = Fixture::new()?;
    let target = f.target()?;
    assert_eq!(
        target.publish(&f.store, "update-picker", || Publication::Unchanged)?,
        Some(Publication::Unchanged)
    );
    assert_eq!(target.state(&f.store)?, State::Failed);
    assert_eq!(
        target.publish(&f.store, "update-picker", || Publication::Interrupted)?,
        Some(Publication::Interrupted)
    );
    let reopened = Store::new(f.store.profile_dir().to_owned());
    assert_eq!(f.target()?.state(&reopened)?, State::Publishing);
    assert_eq!(
        f.target()?
            .publish(&reopened, "update-picker", || panic!("uncertain outcome"))?,
        None
    );
    Ok(())
}

#[test]
fn strict_leaf_rejects_paths_ref_syntax_and_new_placeholders() {
    for name in ["fix-search", "update-native-chat", "surface-issue-512"] {
        assert!(valid_slug(name));
    }
    for name in [
        "",
        "main",
        "HEAD",
        "fix\nnow",
        "a.b",
        "--force",
        "../repo",
        "task/child",
        "a-b-c-d-e",
        "a--b",
        "a-",
        "coral",
        "coral-2",
        "deadbeef",
        "환경",
        "fix.lock",
        "com1",
        "lpt9",
    ] {
        assert!(!valid_slug(name), "{name}");
    }
}

/// A workspace the desktop's dialog made on `branch`, the way it makes one.
fn made(f: &Fixture, branch: &str) -> io::Result<Workspace> {
    let tree = f.store.create_worktree(&f.project, branch, None)?;
    let pin = Checkout::read(&f.project.path, &tree.path)?;
    f.store.remember_made_up_name(&f.project, &tree, &pin)?;
    f.store
        .record_workspace_creation(&f.project, &tree, &pin, CreationSource::Desktop)?;
    Ok(tree)
}

fn shown(f: &Fixture, tree: &Workspace) -> io::Result<(Option<String>, Option<String>)> {
    let rows = f.store.listed_workspace_metadata(&f.project, true)?;
    let (row, meta, _) = rows
        .into_iter()
        .find(|(row, _, _)| row.path == tree.path)
        .unwrap();
    Ok((meta.name, row.branch))
}

#[test]
fn a_made_up_name_is_replaced_once_with_its_branch_and_never_the_folder() -> io::Result<()> {
    let f = Fixture::new()?;
    let tree = made(&f, "me/workspace-1f3c")?;
    let target = Target::made_up(&f.store, &tree.path).unwrap();
    let setting = ["config", "branch.me/workspace-1f3c.description", "Mine"];
    git(&tree.path, &setting)?;
    let named = target
        .name(&f.store, "me/fix-login-redirect-in-settings")?
        .unwrap();
    assert_eq!(named.branch, "me/fix-login-redirect-in");
    assert_eq!((named.path, named.refused), (tree.path.clone(), None));
    let after = shown(&f, &tree)?;
    assert_eq!(after.0.as_deref(), Some("Fix login redirect in"));
    assert_eq!(after.1.as_deref(), Some("me/fix-login-redirect-in"));
    git(&tree.path, &["rev-parse", "--verify", "HEAD"])?;
    // Its log and its settings come along.
    let renamed = "refs/heads/me/fix-login-redirect-in";
    git(&tree.path, &["reflog", "exists", renamed])?;
    let setting = "branch.me/fix-login-redirect-in.description";
    git(&tree.path, &["config", "--get", setting])?;
    let gone = git(
        &tree.path,
        &["rev-parse", "--verify", "refs/heads/me/workspace-1f3c"],
    );
    assert!(gone.is_err());
    // Not a second time, not even with the name taken back.
    assert!(target.name(&f.store, "update-picker")?.is_none());
    let none = Patch {
        name: Some(String::new()),
        ..Default::default()
    };
    f.store.workspace_metadata(&f.project, &tree, none)?;
    assert!(Target::made_up(&f.store, &tree.path).is_none());
    assert_eq!(
        shown(&f, &tree)?,
        (None, Some("me/fix-login-redirect-in".into()))
    );
    Ok(())
}

#[test]
fn only_a_name_the_dialog_made_up_is_replaced() -> io::Result<()> {
    let f = Fixture::new()?;
    // The command line's and a paired client's own names, which others may go by.
    assert!(Target::made_up(&f.store, &f.tree.path).is_none());
    // One that was typed looks the same, but nobody kept that it was made up.
    let typed = f.store.create_worktree(&f.project, "workspace-abc", None)?;
    assert!(Target::made_up(&f.store, &typed.path).is_none());
    assert!(Target::made_up(&f.store, &f.project.path).is_none());
    assert!(Target::made_up(&f.store, Path::new("missing")).is_none());
    // A paired client gets no say over the dialog's names.
    let tree = made(&f, "workspace-1")?;
    assert!(Target::made_up(&f.store, &tree.path).is_some());
    let theirs = Target::capture(&f.store, &f.project, &tree.path, &f.registration);
    assert!(theirs.is_err());
    // Another branch there is the user's choice.
    git(&tree.path, &["switch", "-q", "-c", "mine"])?;
    assert!(Target::made_up(&f.store, &tree.path).is_none());
    for (branch, before) in [
        ("workspace-1f3c", Some("")),
        ("feature-workspace-0", Some("feature-")),
        ("a/b/workspace-ffff", Some("a/b/")),
        ("workspace-", None),
        ("workspace-1f3c5", None),
        ("workspace-login", None),
        ("workspace-1F", None),
        ("my-workspace", None),
    ] {
        assert_eq!(made_up::prefix(branch), before, "{branch}");
    }
    Ok(())
}

#[test]
fn an_answer_that_comes_late_changes_nothing_the_user_did() -> io::Result<()> {
    let f = Fixture::new()?;
    let target = |branch: &str| -> io::Result<(Workspace, Target)> {
        let tree = made(&f, branch)?;
        let target = Target::made_up(&f.store, &tree.path).unwrap();
        Ok((tree, target))
    };
    let named = |target: &Target| Ok::<_, io::Error>(target.name(&f.store, "fix-it")?.is_some());

    let (tree, waits) = target("workspace-1")?;
    let mine = Patch {
        name: Some("Mine".into()),
        ..Default::default()
    };
    f.store.workspace_metadata(&f.project, &tree, mine)?;
    assert!(!named(&waits)?);
    assert_eq!(
        shown(&f, &tree)?,
        (Some("Mine".into()), Some("workspace-1".into()))
    );

    let (tree, waits) = target("workspace-2")?;
    git(&tree.path, &["branch", "-m", "mine"])?;
    assert!(!named(&waits)?);
    assert_eq!(shown(&f, &tree)?, (None, Some("mine".into())));

    let (tree, waits) = target("workspace-3")?;
    f.store.set_archived(&f.project, &tree.path, true)?;
    assert!(!named(&waits)?);
    assert_eq!(shown(&f, &tree)?, (None, Some("workspace-3".into())));

    let (tree, waits) = target("workspace-4")?;
    let path = tree.path.to_str().unwrap();
    git(&f.project.path, &["worktree", "remove", path])?;
    assert!(!named(&waits)?);
    // Nor is another checkout that came to its place.
    git(&f.project.path, &["worktree", "add", path, "workspace-4"])?;
    assert!(!named(&waits)?);
    assert_eq!(shown(&f, &tree)?, (None, Some("workspace-4".into())));
    Ok(())
}

#[test]
fn a_branch_others_know_keeps_its_name_and_the_workspace_gets_its_own() -> io::Result<()> {
    let f = Fixture::new()?;
    let repo = &f.project.path;
    let name = |branch: &str, prepare: &dyn Fn(&Workspace) -> io::Result<()>| {
        let tree = made(&f, branch)?;
        prepare(&tree)?;
        let target = Target::made_up(&f.store, &tree.path).unwrap();
        let named = target.name(&f.store, "fix-login")?.unwrap();
        assert_eq!(shown(&f, &tree)?.1.as_ref(), Some(&named.branch));
        // The branch still has the made-up name, but this happens once.
        assert!(Target::made_up(&f.store, &tree.path).is_none());
        Ok::<_, io::Error>((shown(&f, &tree)?.0.unwrap(), named.branch, named.refused))
    };
    // Pushed, also where Git does not follow the remote branch.
    let pushed = name("workspace-1", &|_| {
        git(
            repo,
            &["update-ref", "refs/remotes/origin/workspace-1", "HEAD"],
        )
    })?;
    assert_eq!(pushed, ("Fix login".into(), "workspace-1".into(), None));
    // Pushed to a place Git keeps no copy of, or the base of another branch.
    let followed = name("workspace-2", &|_| {
        git(
            repo,
            &["config", "branch.child.merge", "refs/heads/workspace-2"],
        )
    })?;
    assert_eq!(followed, ("Fix login 2".into(), "workspace-2".into(), None));
    let renamed = name("workspace-5", &|_| {
        git(
            repo,
            &["config", "branch.workspace-5.merge", "refs/heads/topic"],
        )
    })?;
    assert_eq!(renamed.1, "workspace-5");
    let elsewhere = name("workspace-3", &|_| {
        let other = f.project.path.with_file_name("other");
        let add = ["worktree", "add", "-f", other.to_str().unwrap()];
        git(repo, &[&add[..], &["workspace-3"]].concat())
    })?;
    assert_eq!(
        elsewhere,
        ("Fix login 4".into(), "workspace-3".into(), None)
    );
    // Git refuses while another one holds HEAD. The branch stays as it was, and that is told.
    let (title, branch, refused) = name("workspace-4", &|tree| {
        let admin = fs::read_to_string(tree.path.join(".git"))?;
        let admin = admin.trim_start_matches("gitdir: ").trim();
        fs::write(Path::new(admin).join("HEAD.lock"), "")
    })?;
    assert_eq!(
        (title.as_str(), branch.as_str()),
        ("Fix login 5", "workspace-4")
    );
    assert!(refused.unwrap().contains("HEAD.lock"));
    let stays = |branch: &str, prepare: &dyn Fn(&Workspace) -> io::Result<()>| {
        let (_, stays, refused) = name(branch, prepare)?;
        assert_eq!(stays, branch);
        Ok::<_, io::Error>(refused)
    };
    // A tool for stacked branches notes the parent of a branch, or keeps a ref of its name.
    stays("workspace-6", &|_| {
        git(repo, &["config", "branch.child.base", "workspace-6"])
    })?;
    stays("workspace-7", &|_| {
        git(
            repo,
            &["update-ref", "refs/branch-metadata/workspace-7", "HEAD"],
        )
    })?;
    stays("workspace-8", &|_| {
        f.store.set_base(repo, Some("workspace-8")).map(|_| ())
    })?;
    f.store.set_base(repo, None)?;
    // It would have no branch to go back to.
    stays("workspace-9", &|tree| git(&tree.path, &["bisect", "start"]))?;
    // Git moves the branch, and then cannot move its settings: it goes back to them.
    let lock = repo.join(".git/config.lock");
    let refused = stays("workspace-a", &|_| {
        git(repo, &["config", "branch.workspace-a.description", "Mine"])?;
        fs::write(&lock, "")
    })?;
    assert!(refused.unwrap().contains("could not lock config file"));
    git(repo, &["show-ref", "--verify", "refs/heads/workspace-a"])?;
    git(repo, &["config", "--get", "branch.workspace-a.description"])?;
    Ok(())
}

#[test]
fn a_name_is_unique_and_only_a_short_one_is_taken_from_an_answer() -> io::Result<()> {
    let f = Fixture::new()?;
    let repo = &f.project.path;
    let remote = "refs/remotes/origin/me/fix-login-3";
    git(repo, &["branch", "me/Fix-Login"])?;
    git(repo, &["tag", "me/fix-login-2"])?;
    git(repo, &["update-ref", remote, "HEAD"])?;
    git(repo, &["branch", "me/fix-login-4/part"])?;
    let other = Patch {
        name: Some("fix LOGIN 5".into()),
        ..Default::default()
    };
    f.store.workspace_metadata(&f.project, &f.tree, other)?;
    let tree = made(&f, "me/workspace-1f3c")?;
    let target = Target::made_up(&f.store, &tree.path).unwrap();
    for none in [
        "",
        "--",
        "I cannot help with that request.",
        "로그인 고치기",
        "main",
        "deadbeef",
        "workspace-12",
        "me/",
        "ok",
        "Certainly!",
        "null",
        "me/com1",
    ] {
        assert!(target.name(&f.store, none).is_err(), "{none}");
    }
    assert_eq!(shown(&f, &tree)?.0, None);
    let named = target.name(&f.store, "Branch name: Fix login!")?.unwrap();
    assert_eq!(named.branch, "me/fix-login-6");
    assert_eq!(shown(&f, &tree)?.0.as_deref(), Some("Fix login 6"));
    Ok(())
}

#[test]
fn a_failure_is_kept_with_its_reason_until_the_workspace_has_a_name() -> io::Result<()> {
    let f = Fixture::new()?;
    let tree = made(&f, "workspace-1f3c")?;
    let why = |store: &Store| -> io::Result<Option<String>> {
        let rows = store.workspaces(&f.project, false)?;
        let mut details = store.workspace_details(&f.project, &rows)?;
        Ok(details.remove(&tree.path).unwrap().unnamed)
    };
    let target = Target::made_up(&f.store, &tree.path).unwrap();
    // Nothing failed yet, and another owner of a failure may not say why.
    assert_eq!(why(&f.store)?, None);
    assert!(target.failed(&f.store)?);
    assert_eq!(why(&f.store)?, None);
    assert!(target.failed_because(&f.store, "usage limit".into())?);
    assert!(target.failed(&f.store)?);
    let reopened = Store::new(f.store.profile_dir().to_owned());
    assert_eq!(why(&reopened)?.as_deref(), Some("usage limit"));
    assert!(target.failed_because(&f.store, "no answer".into())?);
    assert_eq!(why(&f.store)?.as_deref(), Some("no answer"));
    // On another branch it is the user's.
    git(&tree.path, &["switch", "-qc", "mine"])?;
    assert_eq!(why(&f.store)?, None);
    git(&tree.path, &["switch", "-q", "workspace-1f3c"])?;
    assert!(target.name(&f.store, "fix-login")?.is_some());
    assert_eq!(why(&f.store)?, None);
    assert!(!target.failed_because(&f.store, "late".into())?);

    let other = made(&f, "workspace-2")?;
    let target = Target::made_up(&f.store, &other.path).unwrap();
    assert!(target.failed_because(&f.store, "usage limit".into())?);
    assert!(target.dismiss(&f.store)?);
    assert!(!target.failed_because(&f.store, "late".into())?);
    let details = f
        .store
        .workspace_details(&f.project, std::slice::from_ref(&other))?;
    assert_eq!(details[&other.path].unnamed, None);
    Ok(())
}
