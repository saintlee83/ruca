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
    ] {
        assert!(!valid_slug(name), "{name}");
    }
}
