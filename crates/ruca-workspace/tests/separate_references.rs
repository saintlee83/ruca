//! A Git file at the registered primary is valid for reference metadata.
//! It must not enroll the external administration directory for relocation.
use ruca_workspace::{
    Project, Store, Workspace, canonical_path,
    lineage::Checkout,
    references::{Edit, Reference},
    workspaces,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};
use uuid::Uuid;

fn git(cwd: &Path, args: &[&str]) -> io::Result<()> {
    let output = Command::new("git")
        .current_dir(cwd)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", cwd.join("no-global-config"))
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

struct Repo {
    store: Store,
    project: Project,
    primary: Workspace,
    linked: Workspace,
    base: PathBuf,
    _tmp: tempfile::TempDir,
}

impl Repo {
    fn new() -> io::Result<Self> {
        let tmp = tempfile::tempdir()?;
        let base = canonical_path(tmp.path())?;
        let admin = base.join("actual git data");
        git(
            &base,
            &[
                "init",
                "-q",
                "-b",
                "main",
                "--separate-git-dir",
                admin.to_str().unwrap(),
                "primary",
            ],
        )?;
        let root = base.join("primary");
        git(&root, &["commit", "-q", "--allow-empty", "-m", "fixture"])?;
        git(
            &root,
            &["worktree", "add", "-q", "-b", "topic", "../linked"],
        )?;
        let store = Store::new(base.join("profile"));
        let project = store.add(&root)?;
        let rows = workspaces(&project)?;
        assert_eq!(rows.len(), 2);
        let primary = rows[0].clone();
        let linked = rows[1].clone();
        assert_eq!(primary.path, root);
        assert!(primary.is_main && !linked.is_main);
        assert_eq!(linked.path, base.join("linked"));
        Ok(Self {
            store,
            project,
            primary,
            linked,
            base,
            _tmp: tmp,
        })
    }
}

const A: &str = "https://github.com/acme/repo/issues/101";
const B: &str = "https://github.com/acme/repo/issues/202";

#[test]
fn primary_and_linked_references_survive_reopen_without_granting_archive() -> io::Result<()> {
    let f = Repo::new()?;
    let p = &f.project;
    for (w, link) in [(&f.primary, A), (&f.linked, B)] {
        let session = Uuid::new_v4();
        let refs = f.store.update_reference(p, w, link, Edit::Select)?;
        assert!(refs[0].selected);
        f.store
            .observe_chat_references(&w.path, session, "codex", &[Reference::parse(link)?])?;
        let reopened = Store::new(f.base.join("profile"));
        let saved = reopened.references(&p.path, &w.path)?;
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].url, link);
        assert_eq!(saved[0].origins[0].session_id, session);
        let (hits, more) =
            reopened.find_references(link, Some(&p.path), None, false, 10, |_, error| {
                error.map_or(Ok(()), Err)
            })?;
        assert!(!more && hits.len() == 1);
        assert_eq!(hits[0].workspace.path, w.path);
        let details = reopened.workspace_details(p, std::slice::from_ref(w))?;
        assert!(details[&w.path].identity.is_some());
        assert_eq!(details[&w.path].links[0].url, link);
        assert!(details[&w.path].links[0].origins.is_empty());
        assert_eq!(
            Checkout::read(&p.path, &w.path).err().unwrap().kind(),
            io::ErrorKind::Unsupported
        );
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    assert!(
        f.store
            .archive_checkout(p, &f.linked.path, f.linked.head.as_deref().unwrap())
            .is_err()
    );
    assert!(f.linked.path.join(".git").is_file());
    assert!(f.store.edit_reference(p, &f.primary, A, false)?.is_empty());
    assert_eq!(f.store.references(&p.path, &f.linked.path)?[0].url, B);
    Ok(())
}

#[test]
fn a_different_common_directory_and_reregistration_do_not_inherit_links() -> io::Result<()> {
    let f = Repo::new()?;
    let p = &f.project;
    f.store.edit_reference(p, &f.primary, A, true)?;
    f.store.edit_reference(p, &f.linked, B, true)?;
    let entry = p.path.join(".git");
    // An equivalent relative pointer identifies the same storage.
    fs::write(&entry, "gitdir: ../actual git data\n")?;
    assert_eq!(f.store.references(&p.path, &p.path)?.len(), 1);
    assert_eq!(f.store.references(&p.path, &f.linked.path)?.len(), 1);
    let other = f.base.join("other git data");
    git(
        &f.base,
        &[
            "init",
            "-q",
            "-b",
            "main",
            "--separate-git-dir",
            other.to_str().unwrap(),
            "other",
        ],
    )?;
    fs::write(&entry, "gitdir: ../other git data\n")?;
    assert!(f.store.references(&p.path, &p.path)?.is_empty());
    assert!(f.store.references(&p.path, &f.linked.path)?.is_empty());
    let replacement = workspaces(p)?.remove(0);
    let rows = f.store.edit_reference(p, &replacement, B, true)?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].url, B);
    f.store.remove(&p.path)?;
    let registered = f.store.add(&p.path)?;
    assert!(
        f.store
            .references(&registered.path, &registered.path)?
            .is_empty()
    );
    Ok(())
}

#[test]
fn a_replaced_external_git_directory_at_the_same_path_loses_the_binding() -> io::Result<()> {
    let f = Repo::new()?;
    let p = &f.project;
    f.store.edit_reference(p, &f.primary, A, true)?;
    let common = f.base.join("actual git data");
    #[cfg(unix)]
    {
        let entry = p.path.join(".git");
        let original = fs::read(&entry)?;
        fs::create_dir_all(f.base.join("redirect/inner"))?;
        std::os::unix::fs::symlink("redirect/inner", f.base.join("shortcut"))?;
        fs::write(&entry, "gitdir: ../shortcut/../actual git data\n")?;
        assert!(f.store.references(&p.path, &p.path)?.is_empty());
        fs::write(entry, original)?;
        assert_eq!(f.store.references(&p.path, &p.path)?.len(), 1);
    }
    fs::rename(&common, f.base.join("old git data"))?;
    git(
        &f.base,
        &[
            "init",
            "-q",
            "-b",
            "main",
            "--separate-git-dir",
            common.to_str().unwrap(),
            "new",
        ],
    )?;
    assert!(f.store.references(&p.path, &p.path)?.is_empty());
    let links = f.store.edit_reference(p, &f.primary, B, true)?;
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].url, B);
    Ok(())
}

#[test]
fn linked_admin_replacement_and_checkout_path_reuse_do_not_adopt_old_origins() -> io::Result<()> {
    let f = Repo::new()?;
    let p = &f.project;
    let w = &f.linked;
    f.store
        .observe_chat_references(&w.path, Uuid::new_v4(), "claude", &[Reference::parse(A)?])?;
    let admin = f.base.join("actual git data/worktrees/linked");
    let commondir = admin.join("commondir");
    let original = fs::read(&commondir)?;
    fs::write(&commondir, "../../../unrelated\n")?;
    assert!(f.store.references(&p.path, &w.path)?.is_empty());
    fs::write(&commondir, original)?;
    let backlink = admin.join("gitdir");
    let original = fs::read(&backlink)?;
    fs::write(&backlink, "../../../primary/.git\n")?;
    assert!(f.store.references(&p.path, &w.path)?.is_empty());
    fs::write(&backlink, original)?;
    assert_eq!(f.store.references(&p.path, &w.path)?.len(), 1);
    git(&p.path, &["worktree", "remove", "../linked"])?;
    git(&p.path, &["worktree", "add", "-q", "../linked", "topic"])?;
    assert!(f.store.references(&p.path, &w.path)?.is_empty());
    let rows = f.store.edit_reference(p, w, B, true)?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].url, B);
    assert!(rows[0].origins.is_empty());
    Ok(())
}
