//! Read PTY and structured turn liveness without exposing transcript content or control.
mod checkout;
mod finished;
pub mod old_chats;
use super::*;
pub use checkout::checkout_busy;
pub(crate) use finished::Finished;
use std::fs::File;

#[derive(Default)]
pub struct Activity {
    pub live_terminals: usize,
    pub unverifiable_terminals: usize,
    pub last_output_at: Option<u64>,
    pub agents: Vec<Agent>,
}
pub struct Agent {
    pub chat: Uuid,
    /// Exact turn that produced this row. It stays on the host.
    pub session: Uuid,
    pub provider: String,
    pub working: bool,
    pub interrupted: bool,
    pub created: u64,
    pub updated: u64,
}

impl Session {
    pub(super) fn bind_activity(&self, interactive: bool, agent: Option<&str>) -> io::Result<()> {
        self.db.execute_batch("CREATE TABLE workspace_activity(root BLOB PRIMARY KEY NOT NULL, interactive INTEGER NOT NULL, last_output_at INTEGER, launch_agent TEXT)").map_err(db_err)?;
        // Unsupported filesystem IDs cannot attest the directory; local work can still proceed.
        if let Ok(root) =
            control::open_directory(Path::new(".")).and_then(|dir| control::file_id(&dir))
        {
            self.db
                .execute(
                    "INSERT INTO workspace_activity(root,interactive,launch_agent) VALUES(?,?,?)",
                    params![root.as_slice(), interactive, agent.filter(|_| interactive)],
                )
                .map_err(db_err)?;
        }
        Ok(())
    }
    /// Whether this is a terminal of its own, and not a turn of a chat. One whose worker did not
    /// record that counts as a terminal.
    pub fn is_terminal(&self) -> io::Result<bool> {
        if !self
            .db
            .table_exists(None, "workspace_activity")
            .map_err(db_err)?
        {
            return Ok(true);
        }
        let sql = "SELECT NOT EXISTS(SELECT 1 FROM workspace_activity WHERE interactive=0)";
        self.db.query_row(sql, [], |r| r.get(0)).map_err(db_err)
    }
    /// How long ago the program last printed something, echoes included. `None` when it never
    /// did or its worker does not record that.
    pub fn quiet_for(&self) -> io::Result<Option<Duration>> {
        if !self
            .db
            .table_exists(None, "workspace_activity")
            .map_err(db_err)?
        {
            return Ok(None);
        }
        let last: Option<u64> = self
            .db
            .query_row(
                "SELECT max(last_output_at) FROM workspace_activity",
                [],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        Ok(last.map(|at| Duration::from_millis(now().saturating_sub(at))))
    }
    pub(super) fn activity_binding(&self, dir: &File) -> io::Result<Option<(bool, Option<u64>)>> {
        let present: bool = self.db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='workspace_activity')", [], |r|r.get(0)).map_err(db_err)?;
        if !present {
            return Ok((self.launch_directory_matches(dir)? == Some(true)).then_some((true, None)));
        }
        self.db
            .query_row(
                "SELECT interactive,last_output_at FROM workspace_activity WHERE root=?",
                [control::file_id(dir)?.as_slice()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)
    }
}

fn read_only(path: &Path) -> io::Result<Connection> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NOFOLLOW
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(db_err)?;
    db.busy_timeout(Duration::from_millis(300))
        .map_err(db_err)?;
    Ok(db)
}

/// Where the session in `directory` was started, read without the rest of its record.
pub(crate) fn recorded_folder(directory: &Path) -> io::Result<PathBuf> {
    private::existing_directory(directory)?;
    let cwd: Vec<u8> = read_only(&directory.join("session.sqlite3"))?
        .query_row("SELECT cwd FROM session", [], |r| r.get(0))
        .map_err(db_err)?;
    Ok(PathBuf::from(serde_json::from_slice::<OsString>(&cwd)?))
}

/// For each authorized launch directory, report only workers bound to the original directory ID.
pub fn workspaces(profile: &Path, dirs: &[(&Path, &File)]) -> io::Result<Vec<Activity>> {
    let mut rows: Vec<_> = dirs.iter().map(|_| Activity::default()).collect();
    let unreadable = visit_bound(
        profile,
        dirs,
        true,
        |_| Ok(()),
        |index, session, interactive, last_output, cwd, chats| {
            let id = session.id;
            let row = &mut rows[index];
            let Ok(info) = session.info() else {
                row.unverifiable_terminals += 1;
                return Ok(());
            };
            let state = info.state;
            if interactive {
                row.last_output_at = row.last_output_at.max(last_output);
                match state {
                    State::Running => row.live_terminals += 1,
                    State::Lost | State::Starting => row.unverifiable_terminals += 1,
                    _ => (),
                }
            } else if let Some(db) = chats {
                // Older turns and imported history have no claim on the current provider's status.
                let turn: Option<(String,String,String,u64)> = db.query_row("SELECT c.id,c.provider,t.state,t.created FROM turns t JOIN chats c ON c.id=t.chat WHERE c.cwd=? AND t.session=? AND t.number=(SELECT MAX(number) FROM turns WHERE chat=c.id)", params![cwd,id.to_string()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional().map_err(db_err)?;
                if let Some((chat, provider, turn, created)) = turn {
                    let working = turn == "running" && state == State::Running;
                    let interrupted = matches!(turn.as_str(), "interrupted" | "failed")
                        || matches!(state, State::Lost | State::Stopped | State::Failed);
                    if working || turn == "completed" || interrupted {
                        row.agents.push(Agent {
                            chat: chat.parse().map_err(io::Error::other)?,
                            session: id,
                            provider,
                            working,
                            interrupted,
                            created,
                            updated: last_output.unwrap_or(created).max(created),
                        });
                        row.last_output_at = row.last_output_at.max(last_output);
                    }
                }
            }
            Ok(())
        },
    )?;
    for (row, (dir, _)) in rows.iter_mut().zip(dirs) {
        // One that may run nobody knows where can run in any of them: nothing may take a
        // workspace for idle because of it. An ended one has no folder and is not unplaced.
        let here = |info: &&Info| info.unplaced() || info.cwd == *dir;
        row.unverifiable_terminals += unreadable.iter().filter(here).count();
        row.agents.sort_by_key(|a| a.chat);
    }
    Ok(rows)
}

pub(crate) fn visit_bound(
    profile: &Path,
    dirs: &[(&Path, &File)],
    include_chats: bool,
    record: impl FnMut(&Session) -> io::Result<()>,
    visit: impl FnMut(usize, Session, bool, Option<u64>, Vec<u8>, Option<&Connection>) -> io::Result<()>,
) -> io::Result<Vec<Info>> {
    visit_bound_with(profile, dirs, include_chats, None, record, visit)
}

/// Only resource sampling may omit confirmed final rows. Activity and
/// history use those rows for timestamps, interrupted turns and names.
/// Returns what stands for the sessions that could not be read.
pub(crate) fn visit_bound_with(
    profile: &Path,
    dirs: &[(&Path, &File)],
    include_chats: bool,
    finished: Option<&mut Finished>,
    mut record: impl FnMut(&Session) -> io::Result<()>,
    mut visit: impl FnMut(
        usize,
        Session,
        bool,
        Option<u64>,
        Vec<u8>,
        Option<&Connection>,
    ) -> io::Result<()>,
) -> io::Result<Vec<Info>> {
    if dirs.is_empty() || !profile.join("sessions").try_exists()? {
        if let Some(index) = finished {
            *index = Finished::default();
        }
        return Ok(vec![]);
    }
    // What `visit` refuses, such as too many sessions, is about the whole answer.
    let mut refused = None;
    let unreadable = visit_profile(profile, include_chats, finished, |session, chats| {
        if refused.is_some() {
            return Ok(());
        }
        record(&session)?;
        let cwd: Vec<u8> = session
            .db
            .query_row("SELECT cwd FROM session", [], |r| r.get(0))
            .map_err(db_err)?;
        let cwd_path = PathBuf::from(serde_json::from_slice::<OsString>(&cwd)?);
        let Some(index) = dirs.iter().position(|(p, _)| *p == cwd_path) else {
            return Ok(());
        };
        let Some((interactive, last_output)) = session.activity_binding(dirs[index].1)? else {
            return Ok(());
        };
        refused = visit(index, session, interactive, last_output, cwd, chats).err();
        Ok(())
    })?;
    refused.map_or(Ok(unreadable), Err)
}

fn read_session(id: Uuid, directory: PathBuf) -> io::Result<Session> {
    let db = read_only(&directory.join("session.sqlite3"))?;
    Session::from_db(id, directory, db)
}

/// Visits every session of the profile, and returns what stands for the ones it could not read.
fn visit_profile(
    profile: &Path,
    include_chats: bool,
    finished: Option<&mut Finished>,
    mut recording: impl FnMut(Session, Option<&Connection>) -> io::Result<()>,
) -> io::Result<Vec<Info>> {
    // SQLite NOFOLLOW also rejects system aliases such as macOS /var. Resolve the owner-selected
    // profile with the same ancestor checks as the worker; session storage still opens no-follow.
    #[cfg(unix)]
    let profile = private::existing_profile(profile)?;
    let root = profile.join("sessions");
    private::existing_directory(&root)?;
    let chat_path = root.join("chats.sqlite3");
    let chats = (include_chats && chat_path.try_exists()?)
        .then(|| read_only(&chat_path))
        .transpose()?;
    let mut next = Finished::default();
    let mut unreadable = Vec::new();
    for entry in root.read_dir()? {
        let entry = entry?;
        let Some(id) = entry
            .file_name()
            .to_str()
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            continue;
        };
        let directory = entry.path();
        let read = private::existing_directory(&directory).and_then(|()| {
            let directory = directory.clone();
            match finished.as_deref() {
                Some(previous) => next.visit(previous, id, directory, |session| {
                    recording(session, chats.as_ref())
                }),
                None => recording(read_session(id, directory)?, chats.as_ref()),
            }
        });
        // One deleted since the folder was listed is not unreadable, only gone.
        if let Err(error) = read
            && !directory
                .symlink_metadata()
                .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        {
            unreadable.push(Info::unreadable(id, &directory, &error));
        }
    }
    if let Some(finished) = finished {
        *finished = next;
    }
    Ok(unreadable)
}

/// Recover only generated basenames under the selected managed worktree parent from ruca history.
pub fn remembered_worktree_names(
    store: &ruca_workspace::Store,
    project: &ruca_workspace::Project,
) -> io::Result<std::collections::BTreeSet<String>> {
    let mut names = std::collections::BTreeSet::new();
    let profile = store.profile_dir();
    if project.kind != ruca_workspace::ProjectKind::Git || !profile.join("sessions").try_exists()? {
        return Ok(names);
    }
    let parent = store.retirement_root(project)?;
    let managed = parent
        .parent()
        .expect("managed path includes a project name");
    let own = store.own_worktree_roots(project)?;
    // The stored cwd is already canonical. Do not resolve a replaced managed parent: its
    // new target could be an unrelated directory whose session basenames are private.
    let unreadable = visit_profile(profile, false, None, |s, _| {
        let cwd: Vec<u8> =
            s.db.query_row("SELECT cwd FROM session", [], |r| r.get(0))
                .map_err(db_err)?;
        let path = PathBuf::from(serde_json::from_slice::<OsString>(&cwd)?);
        // The innermost first: one folder of the project can lie in another.
        let mut roots = own.iter().rev();
        let leaf = if let Some(rel) = roots.find_map(|root| path.strip_prefix(root).ok()) {
            rel.components().next()
        } else if let Ok(rel) = path.strip_prefix(managed) {
            let mut parts = rel.components();
            match parts.next() {
                Some(std::path::Component::Normal(namespace))
                    if store.same_retirement_namespace(project, namespace)? =>
                {
                    parts.next()
                }
                _ => None,
            }
        } else {
            None
        };
        if let Some(std::path::Component::Normal(leaf)) = leaf
            && let Some(name) = leaf.to_str()
        {
            let name = name.to_lowercase();
            if ruca_workspace::retired_names::generated_name(&name) {
                names.insert(name);
            }
        }
        Ok(())
    })?;
    // An incomplete list would offer a name again that an unread session still holds.
    match unreadable.into_iter().next() {
        Some(info) => Err(io::Error::other(info.error.unwrap_or_default())),
        None => Ok(names),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn activity_accepts_a_trusted_profile_alias_but_refuses_a_linked_database() -> io::Result<()> {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let tmp = tempfile::tempdir()?;
        fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o700))?;
        let profile = tmp.path().join("profile");
        let alias = tmp.path().join("alias");
        let _store = Store::at(&profile)?;
        symlink(&profile, &alias)?;
        let dir = control::open_directory(tmp.path())?;
        let targets = [(tmp.path(), &dir)];
        let chat = profile.join("sessions/chats.sqlite3");
        drop(Connection::open(&chat).map_err(db_err)?);
        assert_eq!(workspaces(&alias, &targets)?[0].live_terminals, 0);
        let moved = tmp.path().join("unshared.sqlite3");
        fs::rename(&chat, &moved)?;
        symlink(moved, chat)?;
        assert!(workspaces(&alias, &targets).is_err());
        Ok(())
    }

    /// A new worktree must not take over the history of one that was at its path before.
    #[cfg(unix)]
    #[test]
    fn names_used_in_a_folder_of_the_project_s_own_are_remembered() -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir()?;
        fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o700))?;
        let root = tmp.path().canonicalize()?;
        let repo = root.join("app");
        let git = |args: &[&str]| {
            let mut git = std::process::Command::new("git");
            git.args(["-c", "user.name=Test", "-c", "user.email=t@example.invalid"]);
            assert!(
                git.arg("-C")
                    .arg(&repo)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        };
        fs::create_dir(&repo)?;
        git(&["init", "-q"]);
        git(&["commit", "-q", "--allow-empty", "-m", "first"]);
        let store = ruca_workspace::Store::new(root.join("profile"));
        let project = store.add(&repo)?;
        let trees = root.join("trees");
        store.set_worktree_folder(&project.path, Some(&trees))?;
        store.create_worktree(&project, "topic", None)?;
        // One in the other.
        for (folder, branch) in [("in", "one"), ("in/side", "two")] {
            store.set_worktree_folder(&project.path, Some(Path::new(folder)))?;
            store.create_worktree(&project, branch, None)?;
        }
        store.set_worktree_folder(&project.path, None)?;
        let _sessions = Store::at(store.profile_dir())?;
        let managed = store.retirement_root(&project)?;
        for cwd in [
            trees.join("app/seahorse/src"),
            trees.join("other/coral"),
            managed.join("nautilus"),
            repo.join("in/abalone"),
            repo.join("in/side/albacore"),
        ] {
            let id = Uuid::new_v4().to_string();
            let dir = store.profile_dir().join("sessions").join(id);
            private::directory(&dir)?;
            let db = Connection::open(dir.join("session.sqlite3")).map_err(db_err)?;
            db.execute_batch("CREATE TABLE session(cwd BLOB)")
                .map_err(db_err)?;
            let cwd = serde_json::to_vec(cwd.as_os_str())?;
            db.execute("INSERT INTO session VALUES(?)", [cwd])
                .map_err(db_err)?;
        }
        let names = remembered_worktree_names(&store, &project)?;
        let names: Vec<_> = names.iter().map(String::as_str).collect();
        assert_eq!(names, ["abalone", "albacore", "nautilus", "seahorse"]);
        Ok(())
    }

    #[test]
    fn read_only_worktree_binding_never_authorizes_terminal_input() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let db = Connection::open_in_memory().map_err(db_err)?;
        let session = Session::from_db(Uuid::new_v4(), tmp.path().into(), db)?;
        let current = control::open_directory(Path::new("."))?;
        let other = control::open_directory(tmp.path())?;
        assert_eq!(session.activity_binding(&current)?, None);
        assert!(session.is_terminal()?);
        session.bind_activity(false, None)?;
        assert!(!session.is_terminal()?);
        assert_eq!(session.activity_binding(&current)?, Some((false, None)));
        assert_eq!(session.activity_binding(&other)?, None);
        assert_eq!(session.launch_directory_matches(&current)?, None);
        Ok(())
    }
}
