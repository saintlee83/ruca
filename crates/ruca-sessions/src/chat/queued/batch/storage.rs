//! Queue cards belong to the single turn they composed. Keep byte ranges
//! into its exact text, so separators in user text never affect recovery.
use super::*;
use rusqlite::Transaction;

pub(super) fn install(tx: &Transaction<'_>) -> io::Result<()> {
    delivery::install(tx)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS chat_queue_batches(
            request TEXT PRIMARY KEY, chat TEXT NOT NULL, session TEXT NOT NULL UNIQUE,
            turn INTEGER NOT NULL UNIQUE, fingerprint BLOB NOT NULL, target BLOB NOT NULL,
            size INTEGER NOT NULL CHECK(size BETWEEN 2 AND 128),
            recovery TEXT NOT NULL DEFAULT 'none', base INTEGER);
         CREATE INDEX IF NOT EXISTS queue_batches_by_chat ON chat_queue_batches(chat,recovery,turn);
         CREATE TABLE IF NOT EXISTS chat_queue_batch_items(
            item TEXT PRIMARY KEY, request TEXT NOT NULL, revision INTEGER NOT NULL,
            position INTEGER NOT NULL, start_byte INTEGER NOT NULL, size INTEGER NOT NULL,
            replacement TEXT UNIQUE NOT NULL, UNIQUE(request,position));

         -- A fresh identity makes every original queue-send retry a receipt
         -- lookup, even after the owner resumes the recovered queue.
         CREATE TRIGGER IF NOT EXISTS restore_queue_batch AFTER UPDATE OF recovery ON chat_queue_batches
         WHEN NEW.recovery='restored' AND OLD.recovery!='restored'
         BEGIN
            INSERT INTO chat_prompts(id,chat,prompt,revision,created,image_ids)
                SELECT f.replacement,NEW.chat,
                       CAST(substr(CAST(t.prompt AS BLOB),f.start_byte+1,f.size) AS TEXT),
                       1,NEW.base+f.position,'[]'
                FROM chat_queue_batch_items f JOIN turns t ON t.number=NEW.turn
                WHERE f.request=NEW.request AND t.session=NEW.session AND t.chat=NEW.chat
                ORDER BY f.position;
            SELECT CASE WHEN changes()!=NEW.size THEN RAISE(ABORT,'incomplete queue recovery') END;
         END;

         -- Also cover detached worker failure, cancellation and crash reconciliation.
         -- Pause before restoring. If new additions have filled the queue, keep
         -- all fragments together until the owner has made enough space.
         CREATE TRIGGER IF NOT EXISTS recover_failed_queue_batch AFTER UPDATE OF state ON turns
         WHEN OLD.state IN ('queued','running')
            AND NEW.state IN ('failed','interrupted','canceled','cancelled','stopped')
            AND EXISTS(SELECT 1 FROM chat_queue_batches
                       WHERE session=NEW.session AND chat=NEW.chat AND turn=NEW.number AND recovery='none')
         BEGIN
            INSERT INTO chat_queue_delivery(chat,generation,paused,previous)
                VALUES(NEW.chat,'batch:'||NEW.session,1,'')
                ON CONFLICT(chat) DO UPDATE SET generation=excluded.generation,paused=1,previous='';
            UPDATE chat_queue_batches
                SET base=coalesce((SELECT min(created) FROM chat_prompts WHERE chat=NEW.chat),NEW.created)-size,
                    recovery=CASE WHEN (SELECT count(*) FROM chat_prompts WHERE chat=NEW.chat)+size<=128
                                  AND coalesce((SELECT min(created) FROM chat_prompts WHERE chat=NEW.chat),NEW.created)>=size
                                  THEN 'restored' ELSE 'pending' END
                WHERE session=NEW.session;
         END;"
    ).map_err(db_err)
}

pub(super) fn reserve(
    tx: &Transaction<'_>,
    chat: Uuid,
    request_id: Uuid,
    fingerprint: &[u8],
    target: &[u8],
    cards: &[Queued],
    body: &body::Body,
) -> io::Result<(Uuid, BatchReceipt)> {
    install(tx)?;
    // The caller's request cannot double as a worker or queued message ID.
    let session = Uuid::new_v4();
    if tx
        .execute(
            "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,?,'queued',?)",
            params![chat.to_string(), session.to_string(), body.prompt, now()],
        )
        .map_err(db_err)?
        != 1
    {
        return Err(changed());
    }
    let record = BatchReceipt {
        client_message_id: request_id,
        turn: tx.last_insert_rowid() as u64,
        message_ids: cards.iter().map(|card| card.id).collect(),
        state: "queued".into(),
        replayed: false,
        recovered: false,
        recovery_pending: false,
    };
    let request = request_id.to_string();
    tx.execute(
        "INSERT INTO chat_queue_batches(request,chat,session,turn,fingerprint,target,size)
        VALUES(?,?,?,?,?,?,?)",
        params![
            request,
            chat.to_string(),
            session.to_string(),
            record.turn,
            fingerprint,
            target,
            cards.len()
        ],
    )
    .map_err(db_err)?;
    let mut insert = tx.prepare(
        "INSERT INTO chat_queue_batch_items(item,request,revision,position,start_byte,size,replacement)
         VALUES(?,?,?,?,?,?,?)").map_err(db_err)?;
    for (position, (card, span)) in cards.iter().zip(&body.fragments).enumerate() {
        insert
            .execute(params![
                card.id.to_string(),
                request,
                card.revision,
                position,
                span.start,
                span.len(),
                Uuid::new_v4().to_string()
            ])
            .map_err(db_err)?;
    }
    let removed = tx
        .execute("DELETE FROM chat_prompts WHERE chat=?", [chat.to_string()])
        .map_err(holds::edit_error)?;
    if removed != cards.len() {
        return Err(changed());
    }
    Ok((session, record))
}

pub(super) fn receipt(
    db: &Connection,
    chat: Uuid,
    request: Uuid,
    expected: Option<&[u8]>,
) -> io::Result<Option<BatchReceipt>> {
    if !installed(db)? {
        return Ok(None);
    }
    let saved=db.query_row(
        "SELECT b.chat,b.turn,b.fingerprint,t.state,b.recovery,b.size
         FROM chat_queue_batches b JOIN turns t ON t.number=b.turn AND t.session=b.session AND t.chat=b.chat
         WHERE b.request=?", [request.to_string()], |r| Ok((
            r.get::<_,String>(0)?,r.get::<_,u64>(1)?,r.get::<_,Vec<u8>>(2)?,
            r.get::<_,String>(3)?,r.get::<_,String>(4)?,r.get::<_,usize>(5)?,
         ))
    ).optional().map_err(db_err)?;
    let Some((owner, turn, fingerprint, state, recovery, count)) = saved else {
        return Ok(None);
    };
    if owner != chat.to_string() || expected.is_some_and(|value| value != fingerprint) {
        return Err(invalid(
            "This request UUID belongs to a different queue batch",
        ));
    }
    let mut stmt = db
        .prepare("SELECT item FROM chat_queue_batch_items WHERE request=? ORDER BY position")
        .map_err(db_err)?;
    let ids = stmt
        .query_map([request.to_string()], |row| {
            row.get::<_, String>(0)?
                .parse::<Uuid>()
                .map_err(|_| rusqlite::Error::InvalidQuery)
        })
        .map_err(db_err)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(db_err)?;
    if count != ids.len() {
        return Err(invalid("Incomplete queue batch receipt"));
    }
    Ok(Some(BatchReceipt {
        client_message_id: request,
        turn,
        message_ids: ids,
        state,
        replayed: true,
        recovered: recovery == "restored",
        recovery_pending: recovery == "pending",
    }))
}

impl Chats {
    pub(in crate::chat::queued) fn pending_queue_recoveries(
        &self,
        chat: Uuid,
    ) -> io::Result<Vec<Uuid>> {
        if !installed(&self.db)? {
            return Ok(vec![]);
        }
        let mut stmt=self.db.prepare(
            "SELECT request FROM chat_queue_batches WHERE chat=? AND recovery='pending' ORDER BY turn LIMIT 128"
        ).map_err(db_err)?;
        stmt.query_map([chat.to_string()], |row| {
            row.get::<_, String>(0)?
                .parse()
                .map_err(|_| rusqlite::Error::InvalidQuery)
        })
        .map_err(db_err)?
        .collect::<rusqlite::Result<_>>()
        .map_err(db_err)
    }

    /// Recover a complete failed send after making room, never by dropping
    /// newer cards. The user must separately review and resume delivery.
    pub fn queue_recover_batch(
        &self,
        chat: Uuid,
        request_id: Uuid,
        version: &str,
    ) -> io::Result<BatchReceipt> {
        if request_id.is_nil() || !valid_version(version) {
            return Err(changed());
        }
        self.reconcile_queue_batch(chat)?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let mut record = receipt(&tx, chat, request_id, None)?.ok_or_else(changed)?;
        if record.recovered {
            return Ok(record);
        }
        if !record.recovery_pending {
            return Err(invalid("The selected batch is not awaiting recovery"));
        }
        let current = self.reviewed_queue(chat, version)?;
        if !current.paused {
            return Err(invalid("Pause delivery before recovering this batch"));
        }
        self.check_batch_idle(chat)?;
        let id = chat.to_string();
        let restored = tx
            .execute(
                "UPDATE chat_queue_batches SET recovery='restored',
                 base=coalesce((SELECT min(created) FROM chat_prompts WHERE chat=?1),?2)-size
             WHERE request=?3 AND chat=?1 AND recovery='pending'
                AND (SELECT count(*) FROM chat_prompts WHERE chat=?1)+size<=128
                AND coalesce((SELECT min(created) FROM chat_prompts WHERE chat=?1),?2)>=size",
                params![id, now(), request_id.to_string()],
            )
            .map_err(db_err)?;
        if restored != 1 {
            return Err(invalid(
                "Make room for every original message before recovering this batch",
            ));
        }
        tx.commit().map_err(db_err)?;
        record.recovered = true;
        record.recovery_pending = false;
        record.replayed = false;
        Ok(record)
    }
}
