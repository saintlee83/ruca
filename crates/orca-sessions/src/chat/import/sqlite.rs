use super::*;
use rusqlite::OpenFlags;
use std::fs;

fn snapshot(path: &Path) -> io::Result<(u64, SystemTime)> {
    for suffix in ["-wal", "-journal"] {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        match fs::metadata(sidecar) {
            Ok(meta) if meta.len() != 0 => {
                return Err(invalid(
                    "use a checkpointed SQLite database or SQLite backup",
                ));
            }
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    let meta = fs::metadata(path)?;
    if !meta.is_file() {
        return Err(invalid("database must be a regular SQLite file"));
    }
    Ok((meta.len(), meta.modified()?))
}

pub(super) fn read_snapshot<T>(
    path: &Path,
    read: impl FnOnce(&Connection) -> io::Result<T>,
) -> io::Result<T> {
    let path = path.canonicalize()?;
    let before = snapshot(&path)?;
    let mut url =
        url::Url::from_file_path(&path).map_err(|_| invalid("invalid SQLite source path"))?;
    url.set_query(Some("immutable=1&mode=ro"));
    let db = Connection::open_with_flags(
        url.as_str(),
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(db_err)?;
    db.set_limit(
        rusqlite::limits::Limit::SQLITE_LIMIT_LENGTH,
        (2 * MAX_RECORD) as i32,
    )
    .map_err(db_err)?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON; BEGIN")
        .map_err(db_err)?;
    let result = read(&db)?;
    if snapshot(&path)? != before {
        return Err(invalid(
            "SQLite source changed during import; retry with a backup",
        ));
    }
    Ok(result)
}
