//! Explicit remote input on the original interactive PTY. Receipts survive host restarts.
use super::*;
use ring::digest;
use std::fs::File;

#[derive(Serialize)]
pub enum Control<'a> {
    Input(&'a str),
    ResetInputModes,
    Fit {
        client: &'a str,
        rows: u16,
        cols: u16,
    },
    /// Change an existing viewport without stealing it back from a newer owner.
    Adjust {
        client: &'a str,
        rows: u16,
        cols: u16,
    },
    Restore {
        client: &'a str,
    },
}
#[derive(Serialize, Deserialize)]
pub enum Accepted {
    Input(usize),
    ResetRequested,
    Size {
        rows: u16,
        cols: u16,
        previous: Option<(u16, u16)>,
    },
}

#[cfg(unix)]
pub(super) fn file_id(dir: &File) -> io::Result<[u8; 16]> {
    use std::os::unix::fs::MetadataExt;
    let m = dir.metadata()?;
    let mut id = [0; 16];
    id[..8].copy_from_slice(&m.dev().to_le_bytes());
    id[8..].copy_from_slice(&m.ino().to_le_bytes());
    Ok(id)
}
#[cfg(windows)]
pub(super) fn file_id(dir: &File) -> io::Result<[u8; 24]> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
    };
    let mut info = FILE_ID_INFO::default();
    if unsafe {
        GetFileInformationByHandleEx(
            dir.as_raw_handle(),
            FileIdInfo,
            (&raw mut info).cast(),
            std::mem::size_of_val(&info) as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let mut id = [0; 24];
    id[..8].copy_from_slice(&info.VolumeSerialNumber.to_le_bytes());
    id[8..].copy_from_slice(&info.FileId.Identifier);
    Ok(id)
}

pub fn open_directory(path: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS);
    }
    options.open(path)
}

/// Match only this explicitly named live interactive terminal against an authorized checkout.
pub fn caller_terminal_parent<'a>(
    store: &ruca_workspace::Store,
    handle: &str,
    mut allowed: impl Iterator<Item = &'a Path>,
) -> Option<(PathBuf, ruca_workspace::lineage::CallerParent)> {
    let id = Uuid::parse_str(handle).ok()?;
    let profile = store.profile_dir();
    if !profile.join("sessions").is_dir() {
        return None;
    }
    let session = Store::at(profile).ok()?.open(id).ok()?;
    let info = session.info().ok()?;
    if info.state != State::Running {
        return None;
    }
    let path = allowed.find(|path| fs::canonicalize(path).is_ok_and(|p| p == info.cwd))?;
    if session
        .launch_directory_matches(&open_directory(path).ok()?)
        .ok()?
        != Some(true)
    {
        return None;
    }
    let parent = store.published_caller_parent(path).ok()??;
    let matches = session.caller_parent_matches(&parent).ok()??;
    matches.then(|| (path.to_owned(), parent))
}

impl Session {
    pub(super) fn bind_control_workspace(&self, profile: &Path, publish: bool) -> io::Result<()> {
        self.db.execute_batch("CREATE TABLE control_workspace(id BLOB NOT NULL);
            CREATE TABLE terminal_registration(generation TEXT PRIMARY KEY NOT NULL);
            CREATE TABLE control_pending(input_id INTEGER PRIMARY KEY,request TEXT NOT NULL UNIQUE,rows INTEGER,cols INTEGER);
            CREATE TABLE control_receipts(request TEXT PRIMARY KEY, fingerprint BLOB NOT NULL, result TEXT NOT NULL);
            CREATE TABLE control_fit(id INTEGER PRIMARY KEY CHECK(id=1),client TEXT NOT NULL,rows INTEGER NOT NULL,cols INTEGER NOT NULL);").map_err(db_err)?;
        // A shell entrusted with local variables still needs the input tables.
        // Leave the grant table empty so no paired client can list or control it.
        if !publish {
            return Ok(());
        }
        let dir = match open_directory(Path::new(".")) {
            Ok(dir) => dir,
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return Ok(()),
            Err(e) => return Err(e),
        };
        // A filesystem without stable directory IDs can still host a local terminal.
        let Ok(id) = file_id(&dir) else {
            return Ok(());
        };
        self.db
            .execute("INSERT INTO control_workspace VALUES(?)", [id.as_slice()])
            .map_err(db_err)?;
        // Ordinary terminals can launch outside registrations. A caller handle can attest
        // only an identity already published at launch and still belonging to this actual cwd.
        let store = ruca_workspace::Store::new(profile.to_owned());
        let Ok(cwd) = ruca_workspace::canonical_path(Path::new(".")) else {
            return Ok(());
        };
        if open_directory(&cwd).and_then(|f| file_id(&f)).ok().as_ref() != Some(&id) {
            return Ok(());
        }
        if let Ok(Some(epoch)) = store.terminal_registration(&cwd) {
            self.db
                .execute("INSERT INTO terminal_registration VALUES(?)", [epoch])
                .map_err(db_err)?;
        }
        if let Ok(Some(parent)) = store.published_caller_parent(&cwd) {
            self.db
                .execute_batch(
                    "CREATE TABLE caller_parent(installation TEXT, workspace TEXT, instance TEXT)",
                )
                .map_err(db_err)?;
            self.db
                .execute(
                    "INSERT INTO caller_parent VALUES(?,?,?)",
                    params![
                        parent.installation_id,
                        parent.workspace_key,
                        parent.instance_id
                    ],
                )
                .map_err(db_err)?;
        }
        Ok(())
    }
    fn caller_parent_matches(
        &self,
        parent: &ruca_workspace::lineage::CallerParent,
    ) -> io::Result<Option<bool>> {
        let stamped: bool = self.db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='caller_parent')",[],|r|r.get(0)).map_err(db_err)?;
        if !stamped {
            return Ok(None);
        }
        self.db
            .query_row(
                "SELECT installation=? AND workspace=? AND instance=? FROM caller_parent",
                params![
                    parent.installation_id,
                    parent.workspace_key,
                    parent.instance_id
                ],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)
    }

    /// None denotes a live worker without enough historical evidence to identify it.
    pub fn active_terminal_matches(
        &self,
        store: &ruca_workspace::Store,
        cwd: &Path,
        directory: &File,
        epoch: &str,
    ) -> io::Result<Option<bool>> {
        if self
            .activity_binding(directory)?
            .is_some_and(|(interactive, _)| !interactive)
        {
            return Ok(Some(false));
        }
        match self.launch_directory_matches(directory)? {
            Some(true) => {}
            other => return Ok(other),
        }
        let has_epoch: bool = self.db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='terminal_registration')",[],|r|r.get(0)).map_err(db_err)?;
        if has_epoch
            && let Some(matches) = self
                .db
                .query_row(
                    "SELECT generation=? FROM terminal_registration",
                    [epoch],
                    |r| r.get(0),
                )
                .optional()
                .map_err(db_err)?
        {
            return Ok(Some(matches));
        }
        // Older Git terminals may already have attested their exact checkout incarnation.
        match store.published_caller_parent(cwd)? {
            Some(parent) => self.caller_parent_matches(&parent),
            None => Ok(None),
        }
    }

    pub fn launch_directory_matches(&self, directory: &File) -> io::Result<Option<bool>> {
        let bound:bool=self.db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='control_workspace' AND type='table')",[],|r|r.get(0)).map_err(db_err)?;
        if !bound {
            return Ok(None);
        }
        let id = file_id(directory)?;
        self.db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM control_workspace WHERE id=?)",
                [id.as_slice()],
                |r| r.get(0),
            )
            .map(Some)
            .map_err(db_err)
    }
    pub fn control(
        &mut self,
        directory: &File,
        request: &str,
        action: Control<'_>,
    ) -> io::Result<Accepted> {
        if self.launch_directory_matches(directory)? != Some(true) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "different launch directory",
            ));
        }
        if request.is_empty() || request.len() > 256 {
            return Err(invalid("invalid control request ID"));
        }
        match &action {
            Control::Input(text) if text.is_empty() || text.len() > INPUT_LIMIT => {
                return Err(invalid("invalid terminal input size"));
            }
            Control::Fit { rows, cols, .. } | Control::Adjust { rows, cols, .. }
                if !(8..=200).contains(rows) || !(20..=400).contains(cols) =>
            {
                return Err(invalid("unsupported terminal size"));
            }
            Control::Fit { client, .. }
            | Control::Adjust { client, .. }
            | Control::Restore { client }
                if client.is_empty()
                    || client.len() > 128
                    || client.chars().any(char::is_control) =>
            {
                return Err(invalid("invalid terminal client ID"));
            }
            _ => {}
        }
        let fingerprint = digest::digest(&digest::SHA256, &serde_json::to_vec(&action)?);
        let live = self.info()?.state == State::Running;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let receipt: Option<(Vec<u8>, String)> = tx
            .query_row(
                "SELECT fingerprint,result FROM control_receipts WHERE request=?",
                [request],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)?;
        if let Some((saved, result)) = receipt {
            if saved != fingerprint.as_ref() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "control request ID already used for a different operation",
                ));
            }
            drop(tx);
            return self.await_control(request, serde_json::from_str(&result)?);
        }
        let running: bool = tx
            .query_row("SELECT state='running' AND stop=0 FROM session", [], |r| {
                r.get(0)
            })
            .map_err(db_err)?;
        if !live || !running {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "terminal is not running",
            ));
        }
        let result = match action {
            Control::ResetInputModes => {
                if !self.has_mode_reset || tx.execute(
                    "UPDATE session SET reset_pending=1 WHERE state='running' AND stop=0 AND reset_pending IS NOT NULL",[]
                ).map_err(db_err)? != 1 {
                    return Err(io::Error::from(io::ErrorKind::Unsupported));
                }
                Accepted::ResetRequested
            }
            Control::Input(text) => {
                Self::queue_input(&tx, text.as_bytes())?;
                Accepted::Input(text.len())
            }
            Control::Fit { client, rows, cols } => {
                tx.execute("INSERT INTO control_fit(id,client,rows,cols)
                    SELECT 1,?1,coalesce(size.rows,session.rows),coalesce(size.cols,session.cols) FROM session LEFT JOIN size ON size.id=1
                    WHERE session.id=1 ON CONFLICT(id) DO UPDATE SET client=excluded.client",[client]).map_err(db_err)?;
                let previous = tx
                    .query_row("SELECT rows,cols FROM control_fit WHERE id=1", [], |r| {
                        Ok((r.get(0)?, r.get(1)?))
                    })
                    .map_err(db_err)?;
                Accepted::Size {
                    rows,
                    cols,
                    previous: Some(previous),
                }
            }
            Control::Adjust { client, rows, cols } => {
                let previous = tx
                    .query_row(
                        "SELECT rows,cols FROM control_fit WHERE id=1 AND client=?",
                        [client],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()
                    .map_err(db_err)?
                    .ok_or_else(|| io::Error::from(io::ErrorKind::PermissionDenied))?;
                Accepted::Size {
                    rows,
                    cols,
                    previous: Some(previous),
                }
            }
            Control::Restore { client } => {
                let base: Option<(u16, u16)> = tx
                    .query_row(
                        "SELECT rows,cols FROM control_fit WHERE id=1 AND client=?",
                        [client],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()
                    .map_err(db_err)?;
                let (rows, cols) = base.ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "no active fit for this terminal client",
                    )
                })?;
                tx.execute("DELETE FROM control_fit WHERE id=1", [])
                    .map_err(db_err)?;
                Accepted::Size {
                    rows,
                    cols,
                    previous: None,
                }
            }
        };
        // Resets use the worker's reset flag, not a synthetic keystroke or resize.
        // Record acceptance in this same transaction without an input queue entry.
        if !matches!(result, Accepted::ResetRequested) {
            let (rows, cols) = if let Accepted::Size { rows, cols, .. } = &result {
                Self::queue_input(&tx, &[])?;
                (Some(*rows), Some(*cols))
            } else {
                (None, None)
            };
            tx.execute(
                "INSERT INTO control_pending(input_id,request,rows,cols) VALUES(?,?,?,?)",
                params![tx.last_insert_rowid(), request, rows, cols],
            )
            .map_err(db_err)?;
        }
        tx.execute(
            "INSERT INTO control_receipts VALUES(?,?,?)",
            params![
                request,
                fingerprint.as_ref(),
                serde_json::to_string(&result)?
            ],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        self.await_control(request, result)
    }

    fn await_control(&self, request: &str, result: Accepted) -> io::Result<Accepted> {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let pending: bool = self
                .db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM control_pending WHERE request=?)",
                    [request],
                    |r| r.get(0),
                )
                .map_err(db_err)?;
            if !pending {
                return Ok(result);
            }
            if Instant::now() >= deadline || self.info()?.state != State::Running {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "PTY worker did not confirm the operation",
                ));
            }
            thread::sleep(Duration::from_millis(15));
        }
    }
}
