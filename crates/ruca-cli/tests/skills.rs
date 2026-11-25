use ruca_workspace::{ProjectKind, Store};
use serde_json::Value;
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};
use tempfile::TempDir;

struct Fixture {
    _tmp: TempDir,
    home: PathBuf,
    root: PathBuf,
    source: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("profile");
        let root = tmp.path().join("project");
        let source = tmp.path().join("bundle");
        fs::create_dir(&root).unwrap();
        fs::create_dir_all(source.join("references")).unwrap();
        Store::new(home.clone())
            .add_as(&root, ProjectKind::Folder)
            .unwrap();
        fs::write(source.join("SKILL.md"),"---\nname: release-notes\ndescription: >-\n  Write release notes\n  from a change list\n---\nRead references/guide.txt.\n").unwrap();
        fs::write(source.join("references/guide.txt"), "one").unwrap();
        Self {
            _tmp: tmp,
            home,
            root,
            source,
        }
    }
    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_ruca"))
            .env("RUCA_HOME", &self.home)
            .args([
                "--json",
                "skills",
                "--worktree",
                self.root.to_str().unwrap(),
            ])
            .args(args)
            .output()
            .unwrap()
    }
    fn ok(&self, args: &[&str]) -> Value {
        let o = self.run(args);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        serde_json::from_slice::<Value>(&o.stdout).unwrap()["result"]["skills"].clone()
    }
    fn src(&self) -> &str {
        self.source.to_str().unwrap()
    }
    fn entry(&self) -> PathBuf {
        self.root.join(".agents/skills/release-notes")
    }
}
#[test]
fn real_project_skill_lifecycle_pins_both_revisions_and_preserves_local_edits() {
    let f = Fixture::new();
    let original = f.ok(&["inspect", f.src()]);
    assert_eq!(
        original["description"],
        "Write release notes from a change list"
    );
    let hash = original["sha256"].as_str().unwrap();
    assert!(!f.root.join(".agents").exists());
    assert!(
        !f.run(&["install", f.src(), "--hash", "wrong"])
            .status
            .success()
    );
    f.ok(&["install", f.src(), "--hash", hash]);
    assert_eq!(
        fs::read(f.entry().join("SKILL.md")).unwrap(),
        fs::read(f.source.join("SKILL.md")).unwrap()
    );
    assert_eq!(f.ok(&["list"])[0]["sha256"], hash);
    assert!(
        !f.run(&["install", f.src(), "--hash", hash])
            .status
            .success()
    );
    fs::write(f.source.join("references/guide.txt"), "two").unwrap();
    let new = f.ok(&["inspect", f.src()]);
    let next = new["sha256"].as_str().unwrap();
    assert_ne!(hash, next);
    assert!(
        !f.run(&["update", f.src(), "--hash", next, "--expected", "wrong"])
            .status
            .success()
    );
    f.ok(&["update", f.src(), "--hash", next, "--expected", hash]);
    assert_eq!(
        fs::read_to_string(f.entry().join("references/guide.txt")).unwrap(),
        "two"
    );
    fs::write(f.entry().join("local.txt"), "owner work").unwrap();
    assert!(
        !f.run(&["remove", "release-notes", "--expected", next])
            .status
            .success()
    );
    assert_eq!(
        fs::read_to_string(f.entry().join("local.txt")).unwrap(),
        "owner work"
    );
    fs::remove_file(f.entry().join("local.txt")).unwrap();
    let store = Store::new(f.home.clone());
    let project = store.list().unwrap().remove(0);
    store.set_archived(&project, &f.root, true).unwrap();
    assert!(
        !f.run(&["remove", "release-notes", "--expected", next])
            .status
            .success()
    );
    store.set_archived(&project, &f.root, false).unwrap();
    f.ok(&["remove", "release-notes", "--expected", next]);
    assert!(!f.entry().exists());
    assert_eq!(f.ok(&["list"]), serde_json::json!([]));
}

#[test]
fn unmanaged_install_and_foreign_or_changed_skill_cannot_be_removed() {
    let f = Fixture::new();
    let metadata = f.ok(&["inspect", f.src()]);
    let hash = metadata["sha256"].as_str().unwrap();
    fs::create_dir_all(f.entry()).unwrap();
    fs::write(f.entry().join("keep"), "foreign").unwrap();
    assert!(
        !f.run(&["install", f.src(), "--hash", hash])
            .status
            .success()
    );
    assert!(
        !f.run(&["remove", "release-notes", "--expected", hash])
            .status
            .success()
    );
    assert_eq!(
        fs::read_to_string(f.entry().join("keep")).unwrap(),
        "foreign"
    );
    fs::remove_dir_all(f.entry()).unwrap();
    fs::write(
        f.source.join("SKILL.md"),
        "---\nname: ../other\ndescription: no\n---",
    )
    .unwrap();
    assert!(!f.run(&["inspect", f.src()]).status.success());
}

#[cfg(unix)]
#[test]
fn symlinked_destinations_and_source_links_never_escape_the_workspace() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    let metadata = f.ok(&["inspect", f.src()]);
    let hash = metadata["sha256"].as_str().unwrap();
    symlink(&f.home, f.root.join(".agents")).unwrap();
    assert!(
        !f.run(&["install", f.src(), "--hash", hash])
            .status
            .success()
    );
    assert!(!f.home.join("skills").exists());
    fs::remove_file(f.root.join(".agents")).unwrap();
    let foreign = f.home.join("private");
    fs::write(&foreign, "private").unwrap();
    symlink(&foreign, f.source.join("ref.txt")).unwrap();
    assert!(!f.run(&["inspect", f.src()]).status.success());
    fs::remove_file(f.source.join("ref.txt")).unwrap();
    fs::hard_link(&foreign, f.source.join("ref.txt")).unwrap();
    assert!(!f.run(&["inspect", f.src()]).status.success());
}

#[test]
fn competing_installs_publish_once_and_interrupted_replacement_recovers() {
    let f = Fixture::new();
    let hash = f.ok(&["inspect", f.src()])["sha256"]
        .as_str()
        .unwrap()
        .to_owned();
    let installed = std::thread::scope(|scope| {
        let jobs: Vec<_> = (0..2)
            .map(|_| {
                scope.spawn(|| {
                    f.run(&["install", f.src(), "--hash", &hash])
                        .status
                        .success()
                })
            })
            .collect();
        jobs.into_iter()
            .map(|j| usize::from(j.join().unwrap()))
            .sum::<usize>()
    });
    assert_eq!(installed, 1);
    let marker = fs::read_to_string(f.entry().join(".ruca-managed-skill-v1")).unwrap();
    let previous = f
        .root
        .join(".agents/.ruca-managed-skills")
        .join(format!(".ruca-{}-previous", marker.lines().next().unwrap()));
    fs::rename(f.entry(), &previous).unwrap();
    assert_eq!(f.ok(&["list"])[0]["status"], "recovery-pending");
    f.ok(&["remove", "release-notes", "--expected", &hash]);
    assert!(!f.entry().exists());
    assert!(!previous.exists());
}
