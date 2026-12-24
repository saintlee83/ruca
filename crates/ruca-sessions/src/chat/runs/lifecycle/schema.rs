//! Existing chat profiles can already have workers. Install the extension atomically
//! on first use of Runs, without requiring every chat client to migrate at startup.
use super::*;

// A worker's chat is bound by its own ID. It keeps its agent when its bot gets another one.
const SOURCES: &str = "CREATE VIEW run_dispatch_sources AS
                SELECT w.task,k.run,k.bot,r.workspace,w.chat,w.turn,t.session,t.state AS turn_state,
                    t.finished,r.state AS run_state,t.answer!='' OR t.error IS NOT NULL AS has_output,c.provider
                FROM run_workers w
                JOIN run_tasks k ON k.id=w.task
                JOIN local_runs r ON r.id=k.run
                JOIN bots b ON b.id=k.bot AND b.cwd=r.workspace
                JOIN chats c ON c.id=w.chat AND c.cwd=r.workspace
                JOIN bot_work a ON a.chat=w.chat AND a.bot=k.bot
                JOIN turns t ON t.chat=w.chat AND t.number=w.turn AND t.prompt=k.prompt;";

pub(super) fn ensure(db: &Connection) -> io::Result<()> {
    // None without the extension, and whether an earlier Ruca made its view.
    let earlier = |db: &Connection| {
        db.query_row(
            "SELECT instr(sql,'c.provider=b.provider')>0 FROM sqlite_schema
             WHERE type='view' AND name='run_dispatch_sources'",
            [],
            |r| r.get::<_, bool>(0),
        )
        .optional()
        .map_err(db_err)
    };
    if earlier(db)? == Some(false) {
        return Ok(());
    }
    let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate).map_err(db_err)?;
    let found = earlier(&tx)?;
    if found == Some(true) {
        tx.execute_batch(&format!("DROP VIEW run_dispatch_sources; {SOURCES}"))
            .map_err(db_err)?;
    }
    if found.is_none() {
        tx.execute_batch(&format!(
            "CREATE TABLE run_worker_lifecycle(
                task TEXT PRIMARY KEY, run TEXT NOT NULL, bot TEXT NOT NULL, workspace BLOB NOT NULL,
                chat TEXT NOT NULL UNIQUE, turn INTEGER NOT NULL UNIQUE, session TEXT NOT NULL UNIQUE,
                state TEXT NOT NULL DEFAULT 'active' CHECK(state IN
                    ('active','user_requested','released','abandoned','stopping','stopped')),
                kept INTEGER NOT NULL DEFAULT 0 CHECK(kept IN (0,1)),
                deadline INTEGER, released_ms INTEGER, abandoned_ms INTEGER);
            CREATE INDEX run_worker_due ON run_worker_lifecycle(workspace,deadline) WHERE deadline IS NOT NULL;
            {SOURCES}
            CREATE VIEW run_bound_workers AS
                SELECT s.*,l.state,l.kept,l.deadline FROM run_worker_lifecycle l
                JOIN run_dispatch_sources s USING(task,run,bot,workspace,chat,turn,session);
            INSERT INTO run_worker_lifecycle(task,run,bot,workspace,chat,turn,session,deadline)
                SELECT task,run,bot,workspace,chat,turn,session,
                  CASE WHEN turn_state IN ('completed','failed')
                       THEN coalesce(finished,CAST(unixepoch('subsec')*1000 AS INTEGER))+{GRACE_MS} END
                FROM run_dispatch_sources;
            CREATE TRIGGER run_bind_worker AFTER INSERT ON run_workers BEGIN
                INSERT INTO run_worker_lifecycle(task,run,bot,workspace,chat,turn,session,deadline)
                SELECT task,run,bot,workspace,chat,turn,session,
                  CASE WHEN turn_state IN ('completed','failed')
                       THEN coalesce(finished,CAST(unixepoch('subsec')*1000 AS INTEGER))+{GRACE_MS} END
                FROM run_dispatch_sources WHERE task=NEW.task;
            END;
            CREATE TRIGGER run_worker_settled AFTER UPDATE OF state ON turns
                WHEN NEW.state NOT IN ('queued','running') BEGIN
                UPDATE run_worker_lifecycle
                   SET state=CASE WHEN state='stopping' THEN 'stopped' ELSE state END,
                       deadline=CASE WHEN state='active' AND kept=0 AND NEW.state IN ('completed','failed')
                         THEN coalesce(deadline,coalesce(NEW.finished,CAST(unixepoch('subsec')*1000 AS INTEGER))+{GRACE_MS}) END
                 WHERE turn=NEW.number AND chat=NEW.chat AND session=NEW.session
                       AND state IN ('active','stopping');
            END;"
        ))
        .map_err(db_err)?;
    }
    tx.commit().map_err(db_err)
}
