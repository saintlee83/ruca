//! Projects that are bare repositories: they have worktrees and no main checkout.
use ruca_workspace::{
    Store, canonical_path,
    index::remote::{Bring, Online, Operation, transfer, transfer_online},
};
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
    let refused = |folder: &Path| {
        let refused = f.store.add(folder).unwrap_err().to_string();
        assert!(refused.contains("start programs"), "{refused}");
        assert!(f.store.list().unwrap().is_empty());
    };
    refused(&folder);
    // One around it has no files that could tell.
    let inner = f.bare("origin/outer.git/info/inner.git");
    git(&f.root, &["init", "-q", "--bare", "origin/outer.git"]);
    git(&f.root.join("origin"), &["add", "outer.git"]);
    refused(&inner);
    // The disk can have the folder in another spelling than Git.
    let parts = f.root.join("origin/parts");
    fs::rename(&parts, f.root.join("origin/away"))?;
    fs::rename(f.root.join("origin/away"), f.root.join("origin/Parts"))?;
    if parts.exists() {
        refused(&folder);
    }
    Ok(())
}

/// As older versions of Git wrote it, and as `core.preferSymlinkRefs` still asks for.
#[cfg(unix)]
#[test]
fn its_head_can_be_a_link_to_a_branch_that_is_packed() -> io::Result<()> {
    let f = Fixture::new()?;
    let folder = f.bare("origin/store.git");
    git(&folder, &["pack-refs", "--all"]);
    fs::remove_file(folder.join("HEAD"))?;
    std::os::unix::fs::symlink("refs/heads/main", folder.join("HEAD"))?;
    let project = f.store.add(&folder)?;
    assert!(project.is_bare());
    f.store.create_worktree(&project, "feature", None)?;
    f.store.remove(&folder)?;
    git(&f.root.join("origin"), &["add", "store.git"]);
    let refused = f.store.add(&folder).unwrap_err();
    assert!(refused.to_string().contains("start programs"), "{refused}");
    Ok(())
}

/// `git clone --mirror` fetches every ref onto itself. Git then takes local branches back to where
/// the server has them, and with `--prune` it deletes the others.
#[test]
fn fetching_and_pulling_in_a_mirror_leaves_its_branches_alone() -> io::Result<()> {
    let f = Fixture::new()?;
    let (origin, folder) = (f.root.join("origin"), f.root.join("mirror.git"));
    git(
        &f.root,
        &["clone", "-q", "--mirror", "origin", "mirror.git"],
    );
    git(&folder, &["config", "core.autocrlf", "false"]);
    let project = f.store.add(&folder)?;
    let path = f.store.create_worktree(&project, "feature", None)?.path;
    let own = |name: &str| {
        git(&path, &["commit", "-q", "--allow-empty", "-m", name]);
        git(&path, &["branch", "-f", name]);
        git(&folder, &["rev-parse", name])
    };
    // Neither is on the server, and it has another commit on main.
    let (kept, main) = (own("kept"), own("main"));
    // Not by a push: that of a newer Git takes the mirror's own branch back too.
    git(&origin, &["branch", "feature"]);
    git(&origin, &["commit", "-q", "--allow-empty", "-m", "second"]);
    let second = git(&origin, &["rev-parse", "HEAD"]);
    let at = |name: &str| git(&folder, &["rev-parse", name]);
    transfer(&path, Operation::Fetch, None, None)?;
    assert_eq!(at("refs/remotes/origin/main"), second);
    let pull = Operation::Pull { ff_only: true };
    // There is nothing new on its branch, so only what comes along could change.
    transfer(&path, pull, None, Some("feature"))?;
    let update = Operation::Update(Bring::Configured);
    assert!(transfer_online(&path, update, None, Some("main"), Some(&Online::default())).is_err());
    assert!(transfer(&path, pull, None, Some("main")).is_err());
    assert_eq!(
        (at("kept"), at("main"), at("feature")),
        (kept, main.clone(), main)
    );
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
    let (name, commit, _, _) =
        f.store
            .refresh_worktree_base(&folder, Some("origin/main"), None, &Default::default())?;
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

/// Nothing has it checked out, and without it a new worktree would have nothing to start from.
#[test]
fn the_branch_that_its_head_names_is_not_offered_for_deletion() -> io::Result<()> {
    let f = Fixture::new()?;
    let folder = f.bare("store.git");
    git(&folder, &["branch", "-m", "main", "trunk"]);
    git(&folder, &["branch", "develop"]);
    git(&folder, &["branch", "topic"]);
    let project = f.store.add(&folder)?;
    f.store.set_base(&folder, Some("develop"))?;
    let head = git(&folder, &["rev-parse", "trunk"]);
    for (name, offered) in [("trunk", false), ("topic", true)] {
        let merged = |own| f.store.merged_branch(&project, name, &head, own);
        assert_eq!(merged(None)?.is_some(), offered, "{name}");
        let path = f.root.join(name);
        let made = f
            .store
            .create_worktree_on_branch(&project, name, Some(&path), None)?;
        assert_eq!(merged(Some(&made.path))?.is_some(), offered, "{name}");
    }
    Ok(())
}

#[test]
fn a_worktree_whose_folder_is_missing_is_dropped_from_it_alone() -> io::Result<()> {
    for name in ["store.git", "team/.bare", "left/.git"] {
        let f = Fixture::new()?;
        let folder = f.bare(name);
        let project = f.store.add(&folder)?;
        let before = entries(&folder);
        let made = f.store.create_worktree(&project, "feature", None)?;
        fs::write(made.path.join("file"), "staged\n")?;
        git(&made.path, &["add", "."]);
        fs::remove_dir_all(&made.path)?;
        let listed = || Ok::<_, io::Error>(f.store.checkouts(&project)?.2.missing);
        let missing = listed()?;
        assert_eq!(missing.len(), 1, "{name}");
        assert_eq!(missing[0].workspace.path, made.path);
        assert!(f.store.workspaces(&project, false)?.is_empty());
        // Nothing takes its place before that.
        assert!(
            f.store
                .create_worktree(&project, "other", Some(&made.path))
                .is_err()
        );
        let shown = f.store.preview_drop(&project, &missing[0])?;
        assert_eq!(shown.staged, ["file"]);
        assert_eq!(f.store.drop_registration(&project, &shown)?, None);
        assert!(listed()?.is_empty());
        assert_eq!(fs::read_dir(folder.join("worktrees"))?.count(), 0);
        assert_eq!(entries(&folder), before, "{name}");
        let head = made.head.unwrap();
        assert_eq!(
            git(&folder, &["rev-parse", "main", "feature"]),
            format!("{head}\n{head}")
        );
        assert_eq!(
            f.store
                .create_worktree_on_branch(&project, "feature", None, None)?
                .path,
            made.path
        );
    }
    Ok(())
}

/// Some keep the worktrees in the repository's own folder.
#[test]
fn a_worktree_inside_its_own_folder_is_deleted_without_the_rest_of_it() -> io::Result<()> {
    let f = Fixture::new()?;
    let folder = f.bare("store.git");
    for name in ["clean", "edited"] {
        git(&folder, &["worktree", "add", "-q", "-b", name, name]);
    }
    let project = f.store.add(&folder.join("clean"))?;
    assert_eq!(project.path, folder);
    let rows = f.store.workspaces(&project, false)?;
    assert_eq!(rows.len(), 2);
    let head = rows[0].head.as_deref().unwrap();
    f.store
        .remove_linked_worktree(&project, &folder.join("clean"), head, 0)?;
    fs::write(folder.join("edited/file"), "unsaved\n")?;
    let plan = f
        .store
        .preview_force_removal(&project, &folder.join("edited"))?;
    f.store.force_remove_worktree(&project, &plan, || Ok(()))?;
    assert!(!folder.join("clean").exists() && !folder.join("edited").exists());
    assert_eq!(git(&folder, &["rev-parse", "main"]), head);
    git(&folder, &["fsck", "--strict"]);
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
