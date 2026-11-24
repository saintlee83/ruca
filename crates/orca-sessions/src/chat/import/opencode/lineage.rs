//! OpenCode 2 materializes forks in the child. A delegated child's parent is only ancestry.
use super::*;

const MAX_DEPTH: usize = 32;
const BAD_LINEAGE: &str = "invalid or unverifiable OpenCode session lineage";

pub(super) fn copied_id(id: &str) -> Option<(&str, &str)> {
    let (prefix, seq) = id.rsplit_once('_')?;
    (prefix.starts_with("msg_")
        && prefix.len() > 4
        && !seq.is_empty()
        && seq.bytes().all(|b| b.is_ascii_digit()))
    .then_some((prefix, seq))
}

fn cutoff(db: &Connection, source: &str, boundary: &ForkBoundary) -> io::Result<i64> {
    // Fetch the boundary from its declared parent. A global lookup can select a sibling's message.
    let mut q = db.prepare("SELECT seq FROM session_message WHERE session_id COLLATE BINARY=? AND id COLLATE BINARY=? LIMIT 2").map_err(db_err)?;
    let mut matches = q
        .query(params![source, boundary.message_id])
        .map_err(db_err)?;
    let row = matches
        .next()
        .map_err(db_err)?
        .ok_or_else(|| invalid(BAD_LINEAGE))?;
    let seq: i64 = row.get(0).map_err(db_err)?;
    if seq < 0 || matches.next().map_err(db_err)?.is_some() {
        return Err(invalid(BAD_LINEAGE));
    }
    Ok(match boundary.cut {
        ForkCut::Before => seq - 1,
        ForkCut::Through => seq,
    })
}

fn verify_prefix(
    db: &Connection,
    child: &str,
    parent: &str,
    end: i64,
    budget: &mut Budget,
) -> io::Result<()> {
    let sql =
        "SELECT seq,id,type,time_created,CASE WHEN length(CAST(data AS BLOB))<=?3 THEN data END
        FROM session_message WHERE session_id COLLATE BINARY=?1 AND seq<=?2 ORDER BY seq LIMIT ?4";
    let mut parent_query = db.prepare(sql).map_err(db_err)?;
    let mut child_query = db.prepare(sql).map_err(db_err)?;
    let limit = MAX_ROWS + 1 - budget.rows;
    let mut source = parent_query
        .query(params![parent, end, MAX_RECORD, limit])
        .map_err(db_err)?;
    let mut copied = child_query
        .query(params![child, end, MAX_RECORD, limit])
        .map_err(db_err)?;
    let mut prior_seq = None;
    let mut prefix = None;
    loop {
        let rows = (
            source.next().map_err(db_err)?,
            copied.next().map_err(db_err)?,
        );
        let (p, c) = match rows {
            (None, None) => break,
            (Some(p), Some(c)) => (p, c),
            _ => return Err(invalid(BAD_LINEAGE)),
        };
        let seq: u64 = p.get(0).map_err(db_err)?;
        let child_id = id(c, 1)?;
        let (group, suffix) = copied_id(&child_id).ok_or_else(|| invalid(BAD_LINEAGE))?;
        if suffix != seq.to_string()
            || prefix.as_deref().is_some_and(|v| v != group)
            || prior_seq.is_some_and(|v| seq <= v)
            || c.get::<_, u64>(0).map_err(db_err)? != seq
            || p.get_ref(2).map_err(db_err)? != c.get_ref(2).map_err(db_err)?
            || p.get::<_, u64>(3).map_err(db_err)? != c.get::<_, u64>(3).map_err(db_err)?
        {
            return Err(invalid(BAD_LINEAGE));
        }
        prefix.get_or_insert_with(|| group.to_owned());
        prior_seq = Some(seq);
        let parent_data = budget.raw(p, 4)?;
        let child_data = budget.raw(c, 4)?;
        if parent_data != child_data
            && serde_json::from_str::<Value>(parent_data)?
                != serde_json::from_str::<Value>(child_data)?
        {
            return Err(invalid(
                "OpenCode copied message differs from its fork source",
            ));
        }
    }
    Ok(())
}

pub(super) fn read(
    db: &Connection,
    selected: &str,
    budget: &mut Budget,
) -> io::Result<(Vec<Origin>, Option<i64>)> {
    let mut lineage = Vec::new();
    let mut seen = HashSet::new();
    let mut current = selected.to_owned();
    let mut selected_cutoff = None;
    let mut inherited_through = Some(i64::MAX);
    loop {
        if !seen.insert(current.clone()) {
            return Err(invalid("cyclic OpenCode session lineage"));
        }
        if current != selected
            && (!session_exists(db, "session_v2", &current)?
                || session_exists(db, "session", &current)?)
        {
            return Err(invalid(BAD_LINEAGE));
        }
        let (parent, fork, boundary, reverted): (Option<String>,Option<String>,Option<String>,bool) =
            db.query_row("SELECT parent_id,fork_session_id,fork_boundary,revert IS NOT NULL FROM session_v2 WHERE id COLLATE BINARY=?",
                [&current], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))
            .map_err(|_|invalid("unsupported OpenCode session lineage metadata"))?;
        if reverted {
            return Err(invalid("reverted OpenCode session lineage is unsupported"));
        }
        let (parent, boundary) = match (parent, fork, boundary) {
            (None, None, None) => break,
            (Some(p), None, None) => (p, None),
            (None, Some(p), Some(raw)) if raw.len() <= 1024 => {
                let boundary: ForkBoundary =
                    serde_json::from_str(&raw).map_err(|_| invalid(BAD_LINEAGE))?;
                if boundary.message_id.is_empty() || boundary.message_id.len() > 256 {
                    return Err(invalid(BAD_LINEAGE));
                }
                (p, Some(boundary))
            }
            _ => return Err(invalid(BAD_LINEAGE)),
        };
        if !crate::chat::opencode::session_id(&parent) || lineage.len() == MAX_DEPTH {
            return Err(invalid(BAD_LINEAGE));
        }
        let origin = if let Some(boundary) = boundary {
            let end = cutoff(db, &parent, &boundary)?;
            if let Some(max) = inherited_through {
                let needed = end.min(max);
                verify_prefix(db, &current, &parent, needed, budget)?;
                inherited_through = Some(needed);
            }
            if current == selected {
                selected_cutoff = Some(end);
            }
            Origin::Fork {
                parent_session_id: parent.clone(),
                boundary,
            }
        } else {
            inherited_through = None;
            Origin::Child {
                parent_session_id: parent.clone(),
            }
        };
        lineage.push(origin);
        current = parent;
    }
    Ok((lineage, selected_cutoff))
}
