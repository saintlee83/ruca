//! Projects that are bare repositories: they have worktrees and no main checkout.
use ruca_workspace::{Store, canonical_path};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::{TempDir, tempdir};

fn git(cwd: &Path, args: &[&str]) -> String {
    let done = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).unwrap().trim().into()
}

struct Fixture {
    _temp: TempDir,
    root: PathBuf,
    store: Store,
}

const HOOKS: &str =
    "scripts:\n  setup: make ready\n  archive: make tidy\nissueCommand: work on it\n";

impl Fixture {
    /// `origin` has one commit with a file and an `orca.yaml`.
    fn new() -> io::Result<Self> {
        let temp = tempdir()?;
        let root = canonical_path(temp.path())?;
        let origin = root.join("origin");
        fs::create_dir(&origin)?;
        git(&origin, &["init", "-q", "-b", "main"]);
        fs::write(origin.join("file"), "first\n")?;
        fs::write(origin.join("orca.yaml"), HOOKS)?;
        git(&origin, &["add", "."]);
        git(&origin, &["commit", "-q", "-m", "first"]);
        let store = Store::new(root.join("profile"));
        Ok(Self {
            _temp: temp,
            root,
            store,
        })
    }

    fn bare(&self, name: &str) -> PathBuf {
        let folder = self.root.join(name);
        fs::create_dir_all(folder.parent().unwrap()).unwrap();
        let target = folder.to_str().unwrap();
        git(&self.root, &["clone", "-q", "--bare", "origin", target]);
        // The tests compare the exact bytes that a worktree gets.
        git(&folder, &["config", "core.autocrlf", "false"]);
        folder
    }
}

/// What is directly in the folder, without what Git keeps there for worktrees and Ruca for a
/// removal that did not end.
fn entries(folder: &Path) -> Vec<String> {
    let mut names: Vec<_> = (fs::read_dir(folder).unwrap())
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| !["worktrees", "logs", "ruca-removed-worktrees"].contains(&name.as_str()))
        .collect();
    names.sort();
    names
}

#[test]
fn every_way_into_a_bare_repository_leads_to_the_one_project() -> io::Result<()> {
    let f = Fixture::new()?;
    let store = f.bare("store.git");
    let hidden = f.bare("team/.bare");
    fs::write(f.root.join("team/.git"), "gitdir: ./.bare\n")?;
    // Some move the checkout's files away and leave `.git`.
    let left = f.bare("left/.git");
    let layouts = [
        (&store, "store", vec![store.clone(), store.join("refs")]),
        (&hidden, "team", vec![f.root.join("team"), hidden.clone()]),
        (&left, "left", vec![f.root.join("left"), left.clone()]),
    ];
    for (folder, name, ways) in layouts {
        let before = entries(folder);
        let (project, new) = f.store.add_new(&ways[0])?;
        assert!(new && project.is_bare());
        assert_eq!((&project.path, project.name.as_str()), (folder, name));
        assert!(f.store.workspaces(&project, false)?.is_empty());
        let made = f.store.create_worktree(&project, "feature", None)?;
        assert!(!made.is_main);
        assert_eq!(fs::read(made.path.join("file"))?, b"first\n");
        // A worktree of it is no project of its own.
        for way in ways.iter().chain([&made.path]) {
            assert_eq!(f.store.add_new(way)?, (project.clone(), false), "{way:?}");
        }
        assert_eq!(f.store.workspaces(&project, false)?, [made]);
        assert_eq!(
            entries(folder),
            before,
            "nothing is written beside Git's data"
        );
    }
    // The three do not share a folder for their worktrees.
    let mut places = f.store.list()?.into_iter().map(|p| {
        let row = f.store.workspaces(&p, false).unwrap().remove(0);
        row.path.parent().unwrap().to_owned()
    });
    let (a, b, c) = (places.next(), places.next(), places.next());
    assert!(a != b && b != c && a != c);
    // The data of an ordinary checkout is not a bare repository.
    let refused = f.store.add(&f.root.join("origin/.git")).unwrap_err();
    assert!(
        refused.to_string().contains("inside a .git folder"),
        "{refused}"
    );
    assert!(!ruca_workspace::is_bare(&f.root.join("origin")));
    assert_eq!(f.store.list()?.len(), 3);
    Ok(())
}

#[test]
fn a_bare_repository_that_came_with_a_checkout_is_refused() -> io::Result<()> {
    let f = Fixture::new()?;
    let folder = f.bare("origin/parts/[a] store.git");
    // Beside the files of a checkout, as in a home folder that is one, it is the user's own.
    let project = f.store.add(&folder)?;
    assert!(project.is_bare());
    f.store.remove(&folder)?;
    git(&f.root.join("origin"), &["add", "parts"]);
    let refused = f.store.add(&folder).unwrap_err();
    assert!(refused.to_string().contains("start programs"), "{refused}");
    assert!(f.store.list()?.is_empty());
    Ok(())
}

#[test]
fn a_bare_repository_whose_head_names_no_commit_asks_for_a_base() -> io::Result<()> {
    let f = Fixture::new()?;
    git(
        &f.root,
        &["init", "-q", "--bare", "-b", "gone", "empty.git"],
    );
    let folder = f.root.join("empty.git");
    let project = f.store.add(&folder)?;
    assert!(f.store.workspaces(&project, false)?.is_empty());
    assert!(f.store.repo_hooks(&project, None)?.setup.is_none());
    let refused = f
        .store
        .create_worktree(&project, "feature", None)
        .unwrap_err();
    assert!(
        refused.to_string().contains("Choose another base"),
        "{refused}"
    );
    // It can have other branches, and one of them as the project's base.
    git(
        &f.root.join("origin"),
        &["push", "-q", "../empty.git", "main"],
    );
    f.store.set_base(&folder, Some("main"))?;
    assert!(f.store.repo_hooks(&project, None)?.setup.is_some());
    f.store.create_worktree(&project, "feature", None)?;
    git(&folder, &["branch", "-D", "main"]);
    assert!(f.store.repo_hooks(&project, None).is_err());
    Ok(())
}

#[test]
fn its_orca_yaml_is_the_one_in_the_commit_that_worktrees_start_from() -> io::Result<()> {
    let f = Fixture::new()?;
    let folder = f.bare("store.git");
    // It lies among Git's own data and is no configuration of the project.
    fs::write(folder.join("orca.yaml"), "scripts:\n  setup: false\n")?;
    let project = f.store.add(&folder)?;
    let hooks = f.store.repo_hooks(&project, None)?;
    let text = |command: Option<ruca_workspace::repo_hooks::CommandText>| command.unwrap().content;
    assert_eq!(text(hooks.setup), "make ready");
    assert_eq!(text(hooks.archive), "make tidy");
    assert_eq!(text(hooks.issue_command), "work on it");
    assert_eq!(text(f.store.repo_issue_command(&project)?), "work on it");
    Ok(())
}

#[test]
fn reading_the_scripts_of_a_partial_clone_fetches_nothing() -> io::Result<()> {
    let f = Fixture::new()?;
    let origin = f.root.join("origin");
    git(&origin, &["config", "uploadpack.allowFilter", "true"]);
    let clone = ["clone", "-q", "--bare", "--no-local", "--filter=blob:none"];
    git(&f.root, &[&clone[..], &["origin", "partial.git"]].concat());
    let project = f.store.add(&f.root.join("partial.git"))?;
    // They are only shown, which is no reason to go over the network.
    assert!(f.store.repo_hooks(&project, None).is_err());
    assert!(f.store.repo_hooks(&project, None).is_err());
    // A worktree needs the files, so what is to run in it is fetched.
    let setup = f.store.new_worktree_setup(&project, None)?;
    assert_eq!(setup.unwrap().content, "make ready");
    assert!(f.store.repo_hooks(&project, None)?.setup.is_some());
    Ok(())
}

#[test]
fn a_base_is_fetched_into_it_and_worktrees_can_go_beside_it() -> io::Result<()> {
    let f = Fixture::new()?;
    let folder = f.bare("team/.bare");
    fs::write(f.root.join("team/.git"), "gitdir: ./.bare\n")?;
    let project = f.store.add(&folder)?;
    let origin = f.root.join("origin");
    git(&origin, &["commit", "-q", "--allow-empty", "-m", "second"]);
    let second = git(&origin, &["rev-parse", "HEAD"]);
    let (name, commit, _) = f
        .store
        .refresh_worktree_base(&folder, Some("origin/main"), None)?;
    assert_eq!(
        (name.as_str(), &commit),
        ("refs/remotes/origin/main", &second)
    );
    // Its own branch stays where it was.
    assert_ne!(git(&folder, &["rev-parse", "main"]), second);
    let beside = f.root.join("team/trees");
    f.store.set_worktree_folder(&folder, Some(&beside))?;
    let made = f
        .store
        .create_worktree_with(&project, "feature", None, Some(&commit), None)?;
    assert_eq!(made.path, beside.join("team/feature"));
    assert_eq!(made.head.as_deref(), Some(second.as_str()));
    let refused = f
        .store
        .set_worktree_folder(&folder, Some(&folder.join("trees")))
        .unwrap_err();
    assert!(
        refused.to_string().contains("inside Git metadata"),
        "{refused}"
    );
    assert!(!folder.join("trees").exists());
    Ok(())
}

#[test]
fn deleting_the_last_worktree_leaves_the_repository() -> io::Result<()> {
    let f = Fixture::new()?;
    let folder = f.bare("store.git");
    let project = f.store.add(&folder)?;
    let clean = f.store.create_worktree(&project, "clean", None)?;
    let edited = f.store.create_worktree(&project, "edited", None)?;
    fs::write(edited.path.join("file"), "unsaved\n")?;
    let head = clean.head.as_deref().unwrap();
    assert!(!f.store.preview_removal(&project, &edited.path)?.removable);
    assert!(f.store.preview_removal(&project, &clean.path)?.removable);
    f.store
        .remove_linked_worktree(&project, &clean.path, head, 0)?;
    let plan = f.store.preview_force_removal(&project, &edited.path)?;
    f.store.force_remove_worktree(&project, &plan, || Ok(()))?;
    assert!(!clean.path.exists() && !edited.path.exists());
    assert!(f.store.workspaces(&project, false)?.is_empty());
    assert_eq!(git(&folder, &["rev-parse", "main"]), head);
    // The repository itself is no worktree that could be deleted.
    assert!(f.store.preview_removal(&project, &folder).is_err());
    assert!(f.store.preview_force_removal(&project, &folder).is_err());
    assert_eq!(f.store.remove(&folder)?, project);
    assert!(folder.join("HEAD").is_file());
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_worktree_of_it_is_archived_and_comes_back() -> io::Result<()> {
    let f = Fixture::new()?;
    let folder = f.bare("store.git");
    let project = f.store.add(&folder)?;
    let made = f.store.create_worktree(&project, "feature", None)?;
    let head = made.head.as_deref().unwrap();
    assert_eq!(f.store.archive_checkout(&project, &made.path, head)?, made);
    assert!(!made.path.exists());
    assert_eq!(
        f.store.workspaces(&project, true)?,
        std::slice::from_ref(&made)
    );
    assert!(f.store.workspaces(&project, false)?.is_empty());
    assert_eq!(f.store.restore_checkout(&project, &made.path)?, made);
    assert_eq!(fs::read(made.path.join("file"))?, b"first\n");
    assert_eq!(f.store.workspaces(&project, false)?, [made]);
    Ok(())
}
