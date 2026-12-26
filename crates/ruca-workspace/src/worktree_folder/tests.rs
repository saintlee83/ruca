use super::*;
use crate::lineage::Checkout;
use std::process::Command;

fn run(path: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(path)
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
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{args:?}: {said}");
    String::from_utf8(out.stdout).unwrap()
}

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    store: Store,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let temp = tempfile::tempdir()?;
        let root = canonical_path(temp.path())?;
        let store = Store::new(root.join("profile"));
        Ok(Self {
            _temp: temp,
            root,
            store,
        })
    }

    fn project(&self, path: &str) -> io::Result<Project> {
        let path = self.root.join(path);
        fs::create_dir_all(&path)?;
        run(&path, &["init", "-q", "-b", "main"]);
        run(&path, &["commit", "-q", "--allow-empty", "-m", "first"]);
        self.store.add(&path)
    }

    fn choose(&self, project: &Project, folder: impl AsRef<Path>) -> io::Result<()> {
        self.store
            .set_worktree_folder(&project.path, Some(folder.as_ref()))
    }

    fn made(&self, project: &Project, branch: &str) -> io::Result<PathBuf> {
        Ok(self.store.create_worktree(project, branch, None)?.path)
    }
}

#[test]
fn a_folder_outside_the_project_gets_one_with_the_project_s_name() -> io::Result<()> {
    let root = if cfg!(windows) { r"C:\src" } else { "/src" };
    let root = Path::new(root);
    let project = root.join("app");
    for (folder, place) in [
        (root.join("trees"), root.join("trees/app")),
        ("../trees".into(), root.join("trees/app")),
        (".ruca/worktrees".into(), project.join(".ruca/worktrees")),
        (project.join("trees"), project.join("trees")),
        (root.join("x/../trees/"), root.join("trees/app")),
        // Beside the repositories: this is the project itself, which is refused later.
        (root.to_owned(), project.clone()),
        (".".into(), project.clone()),
    ] {
        assert_eq!(worktree_place(&project, &folder)?, place, "{folder:?}");
    }
    Ok(())
}

#[test]
fn new_worktrees_follow_the_folder_and_the_others_stay() -> io::Result<()> {
    let f = Fixture::new()?;
    let project = f.project("app")?;
    let trees = f.root.join("My trées");
    let before = f.made(&project, "before")?;
    f.choose(&project, &trees)?;
    let chosen = f.store.repo_settings(&project.path)?.worktree_folder;
    assert_eq!(chosen.as_ref(), Some(&trees));

    // By name, on a branch that exists, with an automatic name, and as a fork of an agent.
    run(&project.path, &["branch", "there"]);
    let named = f.made(&project, "feature/login")?;
    assert_eq!(named, trees.join("app/feature-login"));
    let there = f
        .store
        .create_worktree_on_branch(&project, "there", None, None)?;
    assert_eq!(there.path, trees.join("app/there"));
    let automatic =
        f.store
            .create_named_automatically(&project, None, None, &Default::default())?;
    assert_eq!(automatic.path.parent(), named.parent());
    let source = f.store.workspaces(&project, false)?.remove(0);
    let identity = Checkout::read(&project.path, &source.path)?;
    let planned = f.store.default_worktree_path(&project.path, "fork")?;
    let fork = f
        .store
        .create_agent_fork(&project, &source, &identity, "fork", &planned)?;
    assert_eq!(fork.path, trees.join("app/fork"));

    // A path that was typed comes first.
    let typed = f.root.join("typed");
    let explicit = f.store.create_worktree(&project, "typed", Some(&typed))?;
    assert_eq!(explicit.path, typed);
    assert!(!f.store.manages_worktree(&project, &typed)?);

    // Nothing moves, and what was made in an earlier folder stays Ruca's to manage.
    f.choose(&project, f.root.join("later"))?;
    let later = f.made(&project, "later")?;
    f.store.set_worktree_folder(&project.path, None)?;
    let shared = f.made(&project, "shared")?;
    assert_eq!(shared.parent(), before.parent());
    let listed = f.store.workspaces(&project, false)?;
    for path in [&before, &named, &there.path, &later, &shared] {
        assert!(path.join(".git").exists() && listed.iter().any(|w| w.path == *path));
        assert!(f.store.manages_worktree(&project, path)?, "{path:?}");
    }
    let head = run(&named, &["rev-parse", "HEAD"]);
    f.store
        .remove_linked_worktree(&project, &named, head.trim(), 0)?;
    assert!(!named.exists());
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_worktree_in_an_earlier_folder_is_archived_and_restored() -> io::Result<()> {
    let f = Fixture::new()?;
    let project = f.project("app")?;
    f.choose(&project, f.root.join("trees"))?;
    let tree = f.store.create_worktree(&project, "topic", None)?;
    f.store.set_worktree_folder(&project.path, None)?;
    let head = tree.head.clone().unwrap();
    f.store.archive_checkout(&project, &tree.path, &head)?;
    assert!(!tree.path.exists());
    assert_eq!(f.store.restore_checkout(&project, &tree.path)?, tree);
    assert!(tree.path.join(".git").exists());
    Ok(())
}

#[test]
fn two_projects_of_one_name_share_a_folder_without_meeting() -> io::Result<()> {
    let f = Fixture::new()?;
    let (one, two) = (f.project("work/app")?, f.project("home/app")?);
    let trees = f.root.join("trees");
    f.choose(&one, &trees)?;
    f.choose(&two, &trees)?;
    assert_eq!(f.made(&one, "fix")?, trees.join("app/fix"));
    assert_eq!(f.made(&two, "fix")?, trees.join("app/fix-2"));
    assert_eq!(f.store.workspaces(&one, false)?.len(), 2);
    assert_eq!(f.store.workspaces(&two, false)?.len(), 2);
    Ok(())
}

#[test]
fn a_folder_that_would_take_worktrees_along_is_refused_and_changes_nothing() -> io::Result<()> {
    let f = Fixture::new()?;
    let project = f.project("code/app")?;
    f.project("code/lib")?;
    let linked = f.root.join("linked");
    f.store.create_worktree(&project, "linked", Some(&linked))?;
    let file = f.root.join("file");
    fs::write(&file, "")?;
    for (folder, why) in [
        (f.root.join("code"), "which is a repository"),
        (".".into(), "which is a repository"),
        ("..".into(), "which is a repository"),
        (".git/trees".into(), "inside Git metadata"),
        (linked.join("trees"), "inside the checkout"),
        (f.root.join("code/lib/trees"), "inside the checkout"),
        (f.root.join("profile/trees"), "among Ruca's own data"),
        (file, "directory"),
    ] {
        let refused = f.choose(&project, &folder).unwrap_err().to_string();
        assert!(refused.contains(why), "{folder:?}: {refused}");
    }
    assert!(
        f.store
            .repo_settings(&project.path)?
            .worktree_folder
            .is_none()
    );
    for made in ["linked/trees", "code/lib/trees", "profile/trees"] {
        assert!(!f.root.join(made).exists(), "{made}");
    }
    // A home folder kept in Git is no reason to refuse what lies in it.
    run(&f.root, &["init", "-q"]);
    f.choose(&project, f.root.join("trees"))?;
    assert_eq!(f.made(&project, "fix")?, f.root.join("trees/app/fix"));
    // A repository that came to be there since is noticed before the next worktree.
    fs::rename(f.root.join("trees/app"), f.root.join("moved"))?;
    run(&f.root, &["init", "-q", "trees/app"]);
    let refused = f.made(&project, "next").unwrap_err().to_string();
    assert!(refused.contains("which is a repository"), "{refused}");
    Ok(())
}

#[test]
fn a_folder_that_went_missing_is_not_made_on_another_disk() -> io::Result<()> {
    let f = Fixture::new()?;
    let project = f.project("app")?;
    let disk = f.root.join("disk");
    f.choose(&project, disk.join("trees"))?;
    fs::rename(&disk, f.root.join("away"))?;
    let refused = f.made(&project, "fix").unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::NotFound);
    assert!(refused.to_string().contains("is not there"), "{refused}");
    assert!(!disk.exists());
    assert!(run(&project.path, &["branch", "--list", "fix"]).is_empty());
    fs::rename(f.root.join("away"), &disk)?;
    assert_eq!(f.made(&project, "fix")?, disk.join("trees/app/fix"));
    // One in the project is on its disk.
    f.choose(&project, "trees")?;
    fs::remove_dir(project.path.join("trees"))?;
    assert_eq!(f.made(&project, "in")?, project.path.join("trees/in"));
    Ok(())
}

#[test]
fn git_ignores_the_worktrees_in_a_folder_of_the_repository() -> io::Result<()> {
    let f = Fixture::new()?;
    let project = f.project("app")?;
    f.choose(&project, ".ruca/worktrees")?;
    let tree = f.made(&project, "fix")?;
    assert_eq!(tree, project.path.join(".ruca/worktrees/fix"));
    assert_eq!(run(&project.path, &["status", "--porcelain"]), "");
    fs::write(tree.join("new"), "")?;
    assert_eq!(run(&tree, &["status", "--porcelain"]), "?? new\n");
    // An agent's fork may go there too, but nowhere else in the repository.
    let source = f.store.workspaces(&project, false)?.remove(0);
    let identity = Checkout::read(&project.path, &source.path)?;
    let fork = |branch: &str, folder: &str| {
        let target = project.path.join(folder).join(branch);
        f.store
            .create_agent_fork(&project, &source, &identity, branch, &target)
    };
    fork("fork", ".ruca/worktrees")?;
    assert!(fork("other", "src").is_err());
    // In a folder with files of its own, new ones have to stay in view.
    fs::create_dir(project.path.join("docs"))?;
    fs::write(project.path.join("docs/page"), "")?;
    f.choose(&project, "docs")?;
    f.made(&project, "more")?;
    assert!(!project.path.join("docs/.gitignore").exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_link_is_followed_and_an_unwritable_folder_refused() -> io::Result<()> {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let f = Fixture::new()?;
    let project = f.project("app")?;
    let real = f.root.join("real");
    fs::create_dir(&real)?;
    let link = f.root.join("link");
    symlink(&real, &link)?;
    f.choose(&project, &link)?;
    let tree = f.made(&project, "fix")?;
    assert_eq!(tree, real.join("app/fix"));
    assert!(f.store.manages_worktree(&project, &tree)?);
    // Into the repository by way of a link is into the repository.
    let inner = f.root.join("inner");
    symlink(project.path.join(".git"), &inner)?;
    assert!(f.choose(&project, &inner).is_err());

    let closed = f.root.join("closed");
    fs::create_dir(&closed)?;
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o500))?;
    // The superuser writes anywhere.
    if fs::write(closed.join("probe"), "").is_err() {
        let refused = f.choose(&project, &closed).unwrap_err().to_string();
        assert!(refused.contains("Ruca cannot write to"), "{refused}");
        let chosen = f.store.repo_settings(&project.path)?.worktree_folder;
        assert_eq!(chosen, Some(link));
    }
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o700))
}

#[test]
fn folders_that_change_by_themselves_are_named() {
    let home = if cfg!(windows) { r"C:\h" } else { "/h" };
    let risk = |path: &str| worktree_risk(&Path::new(home).join(path));
    for path in [
        "Library/Mobile Documents/com~apple~CloudDocs/trees",
        "Library/CloudStorage/GoogleDrive-a/trees",
        "Dropbox/trees",
        "OneDrive - Company/trees",
    ] {
        assert!(
            risk(path).is_some_and(|r| r.contains("cloud service")),
            "{path}"
        );
    }
    for path in ["trees", "dropbox-sdk/trees", "Documents/trees"] {
        assert_eq!(risk(path), None, "{path}");
    }
    let temp = worktree_risk(&std::env::temp_dir().join("trees"));
    assert!(temp.is_some_and(|r| r.contains("temporary")));
}
