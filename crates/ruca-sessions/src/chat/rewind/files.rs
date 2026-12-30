//! Orca's Also rewind workspace files: a snapshot of the workspace before each turn, and going
//! back to it together with the chat.
use super::*;
use crate::{
    State,
    agent_report::{Reports, State as Agent},
};
use ruca_workspace::{
    file_snapshots::{Additional, GONE, Plan, Snapshots},
    index::activity,
    simplified_path,
};
use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

/// A turn waits no longer than this for its snapshot, as in Orca.
const BEFORE_TURN: Duration = Duration::from_secs(5);
const ASKED_FOR: Duration = Duration::from_secs(60);
/// The turns of a chat that keep their snapshot, as in Orca.
const TURNS_KEPT: u32 = 30;

/// After two in a row that took too long, messages go without one for a while, as in Orca. Each
/// would be held up for nothing in a folder that is too large.
const PAUSE: Duration = Duration::from_secs(5 * 60);
const LATE: &str =
    "The file snapshot for this message took too long, so the message went without one.";
const PAUSED: &str =
    "File snapshots took too long here a moment ago, so this message went without one.";

/// `why`: there is no snapshot, for this reason.
pub(super) const TABLE: &str = "CREATE TABLE IF NOT EXISTS chat_file_snapshots(
    session TEXT PRIMARY KEY,why TEXT);
    CREATE TABLE IF NOT EXISTS chat_extra_snapshots(
        chat TEXT NOT NULL,cwd BLOB NOT NULL,path TEXT NOT NULL,module TEXT,PRIMARY KEY(chat,cwd,path));
    CREATE TRIGGER IF NOT EXISTS chat_extra_snapshots_removed AFTER DELETE ON chats
        BEGIN DELETE FROM chat_extra_snapshots WHERE chat=OLD.id; END;";

/// What going back, or undoing that, does to the workspace's files, as the user was shown it.
#[derive(Clone, Debug)]
pub struct Files {
    /// The snapshot they go to: a turn's, or that of the undo.
    snapshot: Uuid,
    pub plan: Plan,
    confirmed: BTreeSet<String>,
}

impl Files {
    pub fn confirm_file(&mut self, path: &str, yes: bool) {
        if yes && self.plan.additional_changes().any(|file| file.path == path) {
            self.confirmed.insert(path.to_owned());
        } else {
            self.confirmed.remove(path);
        }
    }

    pub fn confirmed(&self, path: &str) -> bool {
        self.confirmed.contains(path)
    }

    pub fn all_confirmed(&self) -> bool {
        self.plan
            .requires_confirmation()
            .all(|path| self.confirmed(path))
    }

    /// Puts the files back as shown and has `chat` follow, or does neither. With `undo`, the files
    /// as they are before stay under that name. Gives the folder with the replaced and deleted
    /// files.
    pub(super) fn restore(
        &self,
        snapshots: &Snapshots,
        undo: Option<Uuid>,
        chat: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<Option<PathBuf>> {
        if !self.all_confirmed() {
            return Err(invalid(
                "Confirm every additional file first. Nothing was changed.",
            ));
        }
        let restored = snapshots
            .restore(self.snapshot, &self.plan, undo)
            .map_err(took_too_long)?;
        match chat() {
            Ok(()) => Ok(restored.finish()),
            Err(chat) => Err(match restored.undo() {
                Ok(()) => chat,
                // By itself the chat's reason can say that nothing was changed.
                Err(files) => io::Error::other(format!(
                    "{} The chat stays as it was, but not all files do. {files}",
                    chat.to_string().replace(" Nothing was changed.", "")
                )),
            }),
        }
    }
}

fn overlap(a: &Path, b: &Path) -> bool {
    let (a, b) = (simplified_path(a), simplified_path(b));
    a.starts_with(b) || b.starts_with(a)
}

impl Chats {
    pub fn extra_rewind_files(&self, chat: Uuid) -> io::Result<Vec<Additional>> {
        self.db.prepare(
            "SELECT path,module FROM chat_extra_snapshots e JOIN chats c ON e.chat=c.id AND e.cwd=c.cwd
             WHERE e.chat=? ORDER BY path"
        ).map_err(db_err)?.query_map([chat.to_string()], |r| Ok(Additional {
            path: r.get(0)?, module: r.get(1)?
        })).map_err(db_err)?.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    pub fn review_extra_file(&self, chat: Uuid, path: &Path) -> io::Result<Additional> {
        if !self.rewinds(chat)? {
            return Err(invalid("This chat cannot rewind files."));
        }
        let cwd = self.info(chat)?.cwd;
        let snapshots = Snapshots::open(self.profile(), &cwd, Instant::now() + ASKED_FOR)?;
        snapshots.review_file(path)
    }

    pub fn add_extra_file(&self, chat: Uuid, shown: &Additional) -> io::Result<()> {
        let cwd = self.info(chat)?.cwd;
        let mut snapshots = Snapshots::open(self.profile(), &cwd, Instant::now() + ASKED_FOR)?;
        if &snapshots.review_file(&cwd.join(&shown.path))? != shown {
            return Err(invalid("The selection changed. Review it again."));
        }
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        if !self.rewinds(chat)? || self.info(chat)?.cwd != cwd {
            return Err(invalid("This workspace changed. Review the file again."));
        }
        let mut chosen = self.extra_rewind_files(chat)?;
        chosen.push(shown.clone());
        snapshots.include(&chosen)?;
        tx.execute(
            "INSERT INTO chat_extra_snapshots(chat,cwd,path,module) SELECT id,cwd,?,? FROM chats WHERE id=?",
            params![shown.path,shown.module,chat.to_string()],
        ).map_err(db_err)?;
        tx.commit().map_err(db_err)
    }

    pub fn remove_extra_file(&self, chat: Uuid, path: &str) -> io::Result<()> {
        self.db
            .execute(
                "DELETE FROM chat_extra_snapshots WHERE chat=? AND path=?",
                params![chat.to_string(), path],
            )
            .map_err(db_err)?;
        Ok(())
    }

    fn file_snapshots(&self, chat: Uuid, cwd: &Path, until: Instant) -> io::Result<Snapshots> {
        let mut snapshots = Snapshots::open(self.profile(), cwd, until)?;
        snapshots.include(&self.extra_rewind_files(chat)?)?;
        Ok(snapshots)
    }

    /// Keeps the workspace's files as they are before this turn. Without a snapshot the turn goes
    /// ahead all the same.
    pub(in crate::chat) fn snapshot_files(&self, turn: Uuid) -> io::Result<()> {
        let Some((chat, cwd)) = self.has_snapshots(turn)? else {
            return Ok(());
        };
        if self.snapshots_pause(turn)? {
            return self.keep_snapshot(turn, Some(PAUSED));
        }
        let until = Instant::now() + BEFORE_TURN;
        let snapshots = self.file_snapshots(chat, &cwd, until);
        let taken = snapshots.as_ref().map_or_else(
            |e| Err(io::Error::new(e.kind(), e.to_string())),
            |snapshots| snapshots.take(turn),
        );
        let why = taken.err().map(|e| match e.kind() {
            io::ErrorKind::TimedOut => LATE.to_owned(),
            io::ErrorKind::InvalidInput => e.to_string(),
            _ => format!("The file snapshot for this message could not be saved: {e}"),
        });
        // Still locked, so that no tidying takes it for one without a turn.
        self.keep_snapshot(turn, why.as_deref())
    }

    /// Whether the last two tries in this chat took too long, the later one not long ago.
    fn snapshots_pause(&self, turn: Uuid) -> io::Result<bool> {
        self.db
            .query_row(
                "SELECT count(*)=2 AND max(created)>?2 FROM
                    (SELECT t.created,s.why FROM chat_file_snapshots s
                     JOIN turns t ON t.session=s.session
                     WHERE t.chat=(SELECT chat FROM turns WHERE session=?1) AND s.why IS NOT ?3
                     ORDER BY t.number DESC LIMIT 2) WHERE why=?4",
                params![
                    turn.to_string(),
                    crate::now().saturating_sub(PAUSE.as_millis() as u64),
                    PAUSED,
                    LATE
                ],
                |r| r.get(0),
            )
            .map_err(db_err)
    }

    fn keep_snapshot(&self, turn: Uuid, why: Option<&str>) -> io::Result<()> {
        self.db
            .execute(
                "INSERT OR REPLACE INTO chat_file_snapshots(session,why) VALUES(?,?)",
                params![turn.to_string(), why],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// The folder of a turn whose chat can go back.
    fn has_snapshots(&self, turn: Uuid) -> io::Result<Option<(Uuid, PathBuf)>> {
        let chat: String = self
            .db
            .query_row(
                "SELECT chat FROM turns WHERE session=?",
                [turn.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        let chat = chat.parse().map_err(io::Error::other)?;
        Ok(match self.rewinds(chat)? {
            true => Some((chat, self.info(chat)?.cwd)),
            false => None,
        })
    }

    fn profile(&self) -> &Path {
        self.store.root.parent().unwrap()
    }

    /// After a turn, drops the snapshots that no turn needs any more.
    pub(in crate::chat) fn tidy_snapshots(&self, turn: Uuid) -> io::Result<()> {
        let Some((_, cwd)) = self.has_snapshots(turn)? else {
            return Ok(());
        };
        let until = Instant::now() + ASKED_FOR;
        let Ok(snapshots) = Snapshots::open(self.profile(), &cwd, until) else {
            return Ok(());
        };
        self.db
            .execute(
                "UPDATE chat_file_snapshots SET why=?1 WHERE why IS NULL AND session IN
                    (SELECT session FROM turns WHERE chat=(SELECT chat FROM turns WHERE session=?2)
                     ORDER BY number DESC LIMIT -1 OFFSET ?3)",
                params![GONE, turn.to_string(), TURNS_KEPT],
            )
            .map_err(db_err)?;
        let keep = self
            .db
            .prepare(
                "SELECT session FROM chat_file_snapshots WHERE why IS NULL
                 UNION SELECT files FROM chat_rewind_undos WHERE files IS NOT NULL",
            )
            .and_then(|mut query| {
                query
                    .query_map([], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(db_err)?;
        let keep: BTreeSet<Uuid> = keep.iter().filter_map(|id| id.parse().ok()).collect();
        snapshots.tidy(&keep)
    }

    /// Refuses while another chat, or an agent in a terminal, works on the same files.
    fn check_alone(&self, chat: Uuid, cwd: &Path) -> io::Result<()> {
        let busy = || {
            invalid(
                "Another chat or agent is working in this workspace. Stop it first to rewind files.",
            )
        };
        let working = self
            .db
            .prepare("SELECT DISTINCT chat FROM turns WHERE state IN ('queued','running')")
            .and_then(|mut query| {
                query
                    .query_map([], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(db_err)?;
        for id in working {
            let id: Uuid = id.parse().map_err(io::Error::other)?;
            if id == chat || !overlap(&self.info(id)?.cwd, cwd) {
                continue;
            }
            self.reconcile(id)?;
            let works = self
                .db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM turns WHERE chat=? AND state IN ('queued','running'))",
                    [id.to_string()],
                    |r| r.get(0),
                )
                .map_err(db_err)?;
            if works {
                return Err(busy());
            }
        }
        for row in self.store.list()? {
            if !matches!(row.state, State::Starting | State::Running) || !overlap(&row.cwd, cwd) {
                continue;
            }
            let session = self.store.open(row.id)?;
            let mut reports = Reports::default();
            reports.poll(&session);
            let works = match reports.current() {
                Some(report) => matches!(report.state, Agent::Working | Agent::Waiting),
                // It does not say what it does.
                None => session.inspect_process(false)?.launch_agent.is_some(),
            };
            if works {
                return Err(busy());
            }
        }
        Ok(())
    }

    /// What going back to just before this message does to the workspace's files, or why they
    /// can't go back.
    pub fn review_rewind_files(&self, chat: Uuid, turn: u64) -> io::Result<Files> {
        let found: Option<(String, Option<Option<String>>)> = self
            .db
            .query_row(
                "SELECT t.session,s.session IS NOT NULL,s.why FROM turns t
                 LEFT JOIN chat_file_snapshots s ON s.session=t.session WHERE t.chat=? AND t.number=?",
                params![chat.to_string(), turn],
                |r| Ok((r.get(0)?, r.get::<_, bool>(1)?.then(|| r.get(2)).transpose()?)),
            )
            .optional()
            .map_err(db_err)?;
        let snapshot = match found {
            Some((session, Some(None))) => session.parse().map_err(io::Error::other)?,
            Some((_, Some(Some(why)))) => return Err(invalid(&why)),
            _ => return Err(invalid("No file snapshot was saved for this message.")),
        };
        let mut files = self.look_at_files(chat, snapshot)?;
        let ran: Vec<(u64, Option<u64>)> = self
            .db
            // One that failed or was canceled before it started has no end and did nothing. That of
            // one whose worker died is not known, but it was over when the next one was sent.
            .prepare(
                "SELECT created,coalesce(finished,(SELECT min(n.created) FROM turns n
                    WHERE n.chat=t.chat AND n.number>t.number))
                 FROM turns t WHERE chat=? AND number>=?
                 AND NOT (finished IS NULL AND state IN ('failed','canceled'))",
            )
            .and_then(|mut query| {
                let ran = |r: &rusqlite::Row| Ok((r.get(0)?, r.get(1)?));
                query
                    .query_map(params![chat.to_string(), turn], ran)?
                    .collect()
            })
            .map_err(db_err)?;
        let worked = |at: &u64| {
            ran.iter()
                .any(|(began, ended)| began <= at && ended.is_none_or(|ended| *at <= ended))
        };
        for file in &mut files.plan.files {
            // A move keeps the time of the content, so that alone does not say who did it.
            file.foreign = file.touched.is_some_and(|times| !times.iter().any(worked));
        }
        files.plan.files.sort_by_key(|file| !file.foreign);
        Ok(files)
    }

    /// What putting a snapshot back does to the files of the chat's folder now. Those that
    /// somebody else changed since come first.
    pub(super) fn look_at_files(&self, chat: Uuid, snapshot: Uuid) -> io::Result<Files> {
        let cwd = self.info(chat)?.cwd;
        self.check_alone(chat, &cwd)?;
        let until = Instant::now() + ASKED_FOR;
        let mut plan = self
            .file_snapshots(chat, &cwd, until)
            .and_then(|snapshots| snapshots.plan(snapshot))
            .map_err(took_too_long)?;
        plan.files.sort_by_key(|file| !file.foreign);
        Ok(Files {
            snapshot,
            plan,
            confirmed: BTreeSet::new(),
        })
    }

    /// Goes back with the files as the user was shown both, or with neither. Gives the folder
    /// with the replaced and deleted files.
    pub fn rewind_with_files(&self, shown: &Rewind, files: &Files) -> io::Result<Option<PathBuf>> {
        self.with_files(shown.chat, |snapshots| {
            // The files wait for what is known to stop the chat.
            if self.review_rewind(shown.chat, shown.turn)? != *shown {
                return Err(went_on());
            }
            let undo = Uuid::new_v4();
            files.restore(snapshots, Some(undo), || self.go_back(shown, Some(undo)))
        })
    }

    /// Runs `work` while nothing else changes the files of the chat's folder, as far as Ruca knows.
    pub(super) fn with_files<T>(
        &self,
        chat: Uuid,
        work: impl FnOnce(&Snapshots) -> io::Result<T>,
    ) -> io::Result<T> {
        let cwd = self.info(chat)?.cwd;
        let until = Instant::now() + ASKED_FOR;
        let snapshots = self
            .file_snapshots(chat, &cwd, until)
            .map_err(took_too_long)?;
        // No Ruca window changes the checkout, and no agent starts in it, until this is over.
        let _changes = activity::try_exclusive(self.profile(), &snapshots.top).map_err(|_| {
            invalid("Git is busy in this workspace. Wait until it is done, then try again.")
        })?;
        let _starts = activity::close(self.profile(), &snapshots.top)?;
        // An agent that starts just now is seen, and a later one finds the folder closed.
        self.store
            .with_starts_paused(|| self.check_alone(chat, &cwd))?;
        work(&snapshots)
    }
}

fn took_too_long(error: io::Error) -> io::Error {
    if error.kind() != io::ErrorKind::TimedOut {
        return error;
    }
    invalid("Looking at the files took too long. Nothing was changed. Try again in a moment.")
}
