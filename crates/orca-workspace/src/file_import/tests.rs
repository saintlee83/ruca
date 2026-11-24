use super::*;
use crate::ProjectKind;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
};
struct Fixture {
    _tmp: tempfile::TempDir,
    work: PathBuf,
    external: PathBuf,
    store: Store,
}
impl Fixture {
    fn new() -> io::Result<Self> {
        let t = tempfile::tempdir()?;
        let dir = t.path().canonicalize()?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
        let work = dir.join("work");
        let external = dir.join("choose");
        let store = Store::new(dir.join("profile"));
        for d in [&work, &external] {
            fs::create_dir(d)?;
        }
        fs::create_dir(work.join("inbox"))?;
        store.add_as(&work, ProjectKind::Folder)?;
        Ok(Self {
            _tmp: t,
            work,
            external,
            store,
        })
    }
    fn run(&self, sources: &[PathBuf]) -> io::Result<serde_json::Value> {
        Ok(serde_json::to_value(self.store.import_files(
            &self.work,
            Path::new("inbox"),
            sources,
            None,
        )?)?)
    }
    fn visible(&self) -> io::Result<Vec<std::ffi::OsString>> {
        fs::read_dir(self.work.join("inbox"))?
            .map(|e| e.map(|v| v.file_name()))
            .collect()
    }
}
#[test]
fn mixed_drop_preserves_contents_empty_directories_and_copy_names() -> io::Result<()> {
    let f = Fixture::new()?;
    let folder = f.external.join("source.ext");
    fs::create_dir_all(folder.join("안녕/empty"))?;
    fs::write(folder.join("안녕/file"), [0, 255, 1])?;
    let dot = f.external.join(".notes");
    fs::write(&dot, b"hidden")?;
    let missing = f.external.join("missing");
    let link = f.external.join("link");
    symlink(&dot, &link)?;
    let unsafe_dir = f.external.join("links");
    fs::create_dir(&unsafe_dir)?;
    symlink(&dot, unsafe_dir.join("leaf"))?;
    let hard = f.external.join("hard");
    fs::hard_link(&dot, &hard)?;
    let regular = f.external.join("ok");
    fs::write(&regular, b"yes")?;
    let original_catalog = fs::read(f.store.profile_dir().join("projects.json"))?;
    let json = f.run(&[
        folder.clone(),
        folder.clone(),
        missing,
        link,
        unsafe_dir,
        hard,
        regular,
    ])?;
    assert_eq!(json[0]["kind"], "directory");
    assert_eq!(json[0]["renamed"], false);
    assert_eq!(
        json[1]["destPath"].as_str(),
        f.work.join("inbox/source copy.ext").to_str()
    );
    assert_eq!(json[1]["renamed"], true);
    for (i, reason) in [
        (2, "missing"),
        (3, "symlink"),
        (4, "symlink"),
        (5, "unsupported"),
    ] {
        assert_eq!(json[i]["status"], "skipped");
        assert_eq!(json[i]["reason"], reason);
    }
    assert_eq!(json[6]["status"], "imported");
    assert!(f.work.join("inbox/source copy.ext/안녕/empty").is_dir());
    assert_eq!(
        fs::read(f.work.join("inbox/source.ext/안녕/file"))?,
        [0, 255, 1]
    );
    assert_eq!(f.visible()?.len(), 3);
    assert_eq!(
        fs::read(f.store.profile_dir().join("projects.json"))?,
        original_catalog
    );
    Ok(())
}
#[test]
fn changes_at_publication_preserve_source_destination_and_catalog_boundaries() -> io::Result<()> {
    let f = Fixture::new()?;
    let src = f.external.join("plan");
    fs::create_dir(&src)?;
    fs::write(src.join("body"), b"old")?;
    let failed = f.store.import_selected(
        &f.work,
        Path::new("inbox"),
        std::slice::from_ref(&src),
        None,
        |_| {
            fs::write(src.join("body"), b"new").unwrap();
        },
    )?;
    assert!(matches!(failed[0], Item::Failed { .. }));
    assert!(f.visible()?.is_empty());
    assert_eq!(fs::read(src.join("body"))?, b"new");
    let imported = f.store.import_selected(
        &f.work,
        Path::new("inbox"),
        std::slice::from_ref(&src),
        None,
        |_| {
            fs::write(f.work.join("inbox/plan"), b"existing").unwrap();
        },
    )?;
    assert!(matches!(imported[0], Item::Imported { renamed: true, .. }));
    assert_eq!(fs::read(f.work.join("inbox/plan"))?, b"existing");
    assert_eq!(fs::read(f.work.join("inbox/plan copy/body"))?, b"new");
    let inside = f.work.join("selected");
    fs::create_dir(&inside)?;
    fs::write(inside.join("keep"), "private")?;
    let protected = f.store.import_selected(
        &f.work,
        Path::new("inbox"),
        std::slice::from_ref(&inside),
        None,
        |_| {
            f.store.add_as(&inside, ProjectKind::Folder).unwrap();
        },
    )?;
    assert!(!matches!(protected[0], Item::Imported { .. }));
    assert!(!f.work.join("inbox/selected").exists());
    assert_eq!(f.run(&[inside.join("keep")])?[0]["status"], "skipped");
    let stale = f.store.import_selected(
        &f.work,
        Path::new("inbox"),
        std::slice::from_ref(&src),
        None,
        |_| {
            f.store.remove(&f.work).unwrap();
            f.store.add_as(&f.work, ProjectKind::Folder).unwrap();
        },
    )?;
    assert!(matches!(stale[0], Item::Failed { .. }));
    assert_eq!(f.visible()?.len(), 2);
    Ok(())
}
#[test]
fn destination_inside_source_and_protected_input_never_get_partial_trees() -> io::Result<()> {
    let f = Fixture::new()?;
    let git = f.external.join("repo");
    fs::create_dir_all(git.join("sub/.git"))?;
    fs::write(git.join("sub/.git/config"), b"private")?;
    assert_eq!(f.run(&[git])?[0]["status"], "skipped");
    assert_eq!(f.run(std::slice::from_ref(&f.work))?[0]["status"], "failed");
    let foreign = f.external.join("other");
    fs::create_dir(&foreign)?;
    f.store.add_as(&foreign, ProjectKind::Folder)?;
    fs::write(foreign.join("secret"), b"foreign")?;
    assert_eq!(
        f.run(&[foreign.join("secret")])?[0]["reason"],
        "permission-denied"
    );
    assert_eq!(
        f.run(&[f.store.profile_dir().join("projects.json")])?[0]["reason"],
        "permission-denied"
    );
    let alias = f.external.join("alias");
    symlink(&foreign, &alias)?;
    assert_ne!(f.run(&[alias.join("secret")])?[0]["status"], "imported");
    let plain = f.external.join("ordinary");
    fs::create_dir(&plain)?;
    fs::write(plain.join("body"), b"undisclosed")?;
    symlink(&plain, f.external.join("redirected"))?;
    assert_ne!(
        f.run(&[f.external.join("redirected/body")])?[0]["status"],
        "imported"
    );
    let work_alias = f.external.join("alias-work");
    symlink(&f.work, &work_alias)?;
    assert!(
        f.store
            .import_files(&work_alias, Path::new("inbox"), &[plain], None)
            .is_err()
    );
    assert!(f.visible()?.is_empty());
    Ok(())
}
