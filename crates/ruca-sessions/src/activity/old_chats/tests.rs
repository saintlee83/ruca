use super::*;
use crate::chat::Provider;
use ruca_workspace::{Project, Workspace, canonical_path};
use rusqlite::params;
use std::{fs, process::Command};

struct Fixture {
    store: Store,
    project: Project,
    topic: Workspace,
    chat: Uuid,
    journal: PathBuf,
    db: Connection,
    worker: Connection,
    ended: u64,
    _tmp: tempfile::TempDir,
}

impl Fixture {
    fn init(repo: &Path) -> io::Result<()> {
        fs::create_dir(repo)?;
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["commit", "-q", "--allow-empty", "-m", "base"],
        ] {
            let output = Command::new("git")
                .current_dir(repo)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env(
                    "GIT_CONFIG_GLOBAL",
                    repo.parent().unwrap().join("empty-config"),
                )
                .env("GIT_ALLOW_PROTOCOL", "file")
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_CONFIG_COUNT")
                .env_remove("GIT_CONFIG_PARAMETERS")
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=test@example.invalid",
                ])
                .args(args)
                .output()?;
            assert!(output.status.success(), "{args:?} {output:?}");
        }
        Ok(())
    }

    fn new() -> io::Result<Self> {
        let temp = tempfile::tempdir()?;
        let root = canonical_path(temp.path())?;
        let repo = root.join("repo");
        Self::init(&repo)?;
        let store = Store::new(root.join("profile"));
        let sessions = crate::Store::at(store.profile_dir())?;
        let project = store.add(&repo)?;
        let topic = store.create_worktree(&project, "topic", None)?;
        let chat = sessions.chats()?.create(&topic.path, Provider::Codex)?;
        let session = Uuid::new_v4();
        let journal = crate::owner_directory(&sessions.root.join(session.to_string()))?;
        fs::File::create_new(journal.join("owner.lock"))?;
        let worker = Connection::open(journal.join("session.sqlite3")).map_err(db_err)?;
        worker.execute_batch("CREATE TABLE session(id INTEGER PRIMARY KEY, cwd BLOB, state TEXT, created INTEGER);
            CREATE TABLE workspace_activity(root BLOB PRIMARY KEY, interactive INTEGER, last_output_at INTEGER);").map_err(db_err)?;
        let cwd = serde_json::to_vec(topic.path.canonicalize()?.as_os_str())?;
        let directory_id = control::file_id(&control::open_directory(&topic.path)?)?;
        let ended = now();
        worker
            .execute(
                "INSERT INTO session VALUES(1,?,'exited',?)",
                params![cwd, ended],
            )
            .map_err(db_err)?;
        worker
            .execute(
                "INSERT INTO workspace_activity VALUES(?,0,?)",
                params![directory_id.as_slice(), ended],
            )
            .map_err(db_err)?;
        let db = Connection::open(sessions.root.join("chats.sqlite3")).map_err(db_err)?;
        db.execute(
            "INSERT INTO turns(chat,session,prompt,answer,state,created,finished)
                VALUES(?,?,'hidden prompt','hidden answer','completed',?,?)",
            params![chat.to_string(), session.to_string(), ended, ended],
        )
        .map_err(db_err)?;
        Ok(Self {
            store,
            project,
            topic,
            chat,
            journal,
            db,
            worker,
            ended,
            _tmp: temp,
        })
    }

    fn remove(&self) -> io::Result<()> {
        self.store.remove_linked_worktree(
            &self.project,
            &self.topic.path,
            self.topic.head.as_deref().unwrap(),
            0,
        )?;
        Ok(())
    }

    fn report(&self) -> io::Result<Inventory> {
        read(&self.store, self.ended + HOUR)
    }

    fn reason(&self) -> io::Result<Reason> {
        let result = self.report()?;
        assert_eq!(result.groups.len(), 1, "{result:?}");
        Ok(result.groups[0].reason)
    }
}

#[test]
fn only_old_unregistered_private_chats_have_a_relative_hint() -> io::Result<()> {
    let f = Fixture::new()?;
    f.store
        .remember_project_directory(&f.project, std::iter::once(&f.topic))?;
    assert_eq!(f.reason()?, Reason::Registered);
    f.remove()?;
    let settings = f.store.profile_dir().join("projects.json");
    let before = fs::read(&settings)?;
    assert_eq!(
        read(&f.store, f.ended + HOUR - 1)?.groups[0].reason,
        Reason::Recent
    );
    let report = f.report()?;
    assert_eq!(
        report.counts,
        Counts {
            unregistered: 1,
            ..Counts::default()
        }
    );
    assert_eq!(
        report.groups[0].location.as_deref(),
        Some(Path::new("worktrees/repo/topic"))
    );
    let text = serde_json::to_string(&report)?;
    assert!(!text.contains("hidden") && !text.contains(&f.chat.to_string()));
    assert!(!text.contains(f.store.profile_dir().to_str().unwrap()));
    assert_eq!(fs::read(settings)?, before);
    assert!(!f.topic.path.exists());
    assert_eq!(
        f.db.query_row("SELECT answer FROM turns", [], |row| row
            .get::<_, String>(0))
            .map_err(db_err)?,
        "hidden answer"
    );
    f.db.execute(
        "INSERT INTO chat_imports(chat,format,source_id) VALUES(?,'import','private')",
        [f.chat.to_string()],
    )
    .map_err(db_err)?;
    assert_eq!(f.report()?.counts, Counts::default());
    Ok(())
}

#[test]
fn owner_lock_live_state_pending_input_and_unverifiable_workers_keep_history() -> io::Result<()> {
    let f = Fixture::new()?;
    f.remove()?;
    let owner = fs::File::options()
        .read(true)
        .write(true)
        .open(f.journal.join("owner.lock"))?;
    owner.try_lock().map_err(io::Error::other)?;
    assert_eq!(f.reason()?, Reason::InUse);
    drop(owner);
    f.worker
        .execute_batch("UPDATE session SET state='running'")
        .map_err(db_err)?;
    assert_eq!(f.reason()?, Reason::InUse);
    f.worker
        .execute_batch(
            "UPDATE session SET state='exited'; UPDATE workspace_activity SET interactive=1",
        )
        .map_err(db_err)?;
    assert_eq!(f.reason()?, Reason::UnverifiedWorker);
    f.worker
        .execute_batch("UPDATE workspace_activity SET interactive=0")
        .map_err(db_err)?;
    f.db.execute("INSERT INTO chat_prompts(id,chat,prompt,revision,created) VALUES('queued',?,'do not send',0,1)", [f.chat.to_string()]).map_err(db_err)?;
    assert_eq!(f.reason()?, Reason::InUse);
    assert_eq!(
        f.db.query_row("SELECT count(*) FROM chat_prompts", [], |r| r
            .get::<_, u64>(0))
            .map_err(db_err)?,
        1
    );
    Ok(())
}

#[test]
fn missing_path_does_not_override_a_git_claim_or_a_renamed_directory() -> io::Result<()> {
    let f = Fixture::new()?;
    let renamed = f.topic.path.with_file_name("moved");
    fs::rename(&f.topic.path, &renamed)?;
    assert_eq!(f.reason()?, Reason::Moved);
    fs::rename(&renamed, f.store.profile_dir().join("elsewhere"))?;
    assert_eq!(f.reason()?, Reason::Reserved);
    Ok(())
}

#[test]
fn recovery_and_a_reused_name_are_never_evidence_of_a_removed_workspace() -> io::Result<()> {
    let f = Fixture::new()?;
    f.remove()?;
    let marker = f.store.profile_dir().join("reconnect-project.json");
    fs::write(&marker, b"private move details")?;
    assert_eq!(f.reason()?, Reason::UnverifiedLocation);
    assert_eq!(fs::read(&marker)?, b"private move details");
    fs::remove_file(marker)?;
    fs::create_dir(&f.topic.path)?;
    assert_eq!(f.reason()?, Reason::UnverifiedLocation);
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn a_retained_removal_only_reserves_its_own_checkout() -> io::Result<()> {
    use ruca_workspace::lineage::{Checkout, recovery::Recovery};
    let f = Fixture::new()?;
    let other = f.project.path.with_file_name("other");
    Fixture::init(&other)?;
    let p = f.store.add(&other)?;
    let child = f.store.create_worktree(&p, "topic", None)?;
    let checkout = Checkout::read(&p.path, &child.path)?;
    let caller = f.store.publish_caller_parent(&p, &child.path, &checkout)?;
    let instance = caller.instance_id.parse().unwrap();
    let recovery = Recovery::new(
        &p,
        &child.path,
        "topic",
        instance,
        f.store.grant_repo_settings(&p)?,
        &child,
        checkout,
    )?;
    recovery.detach(&f.store, None, || Ok(()))?;
    f.remove()?;
    assert!(Locations::read(&f.store).places.claim(&child.path) == Some(Claim::Reserved));
    assert_eq!(f.reason()?, Reason::Unregistered);
    let retained = f.store.profile_dir().join("worktree-removals");
    assert!(
        retained
            .join(instance.to_string())
            .join("checkout")
            .is_dir()
    );
    fs::create_dir(retained.join("damaged"))?;
    assert_eq!(f.reason()?, Reason::UnverifiedLocation);
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn archived_worktree_retains_its_chat_even_without_a_directory() -> io::Result<()> {
    let f = Fixture::new()?;
    f.store
        .archive_checkout(&f.project, &f.topic.path, f.topic.head.as_deref().unwrap())?;
    assert!(!f.topic.path.exists());
    assert_eq!(f.reason()?, Reason::Archived);
    assert!(!f.topic.path.exists());
    Ok(())
}

#[test]
fn never_creates_a_profile_or_migrates_an_unknown_database() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let store = Store::new(tmp.path().join("absent"));
    assert_eq!(inventory(&store)?.counts, Counts::default());
    assert!(!store.profile_dir().exists());
    let sessions = crate::Store::at(store.profile_dir())?;
    let db = Connection::open(sessions.root.join("chats.sqlite3")).map_err(db_err)?;
    db.execute_batch("PRAGMA user_version=9000")
        .map_err(db_err)?;
    assert!(inventory(&store).is_err());
    assert_eq!(
        db.pragma_query_value(None, "user_version", |r| r.get::<_, u64>(0))
            .map_err(db_err)?,
        9000
    );
    Ok(())
}
