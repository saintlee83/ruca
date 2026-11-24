//! An owner-approved branch move also needs to protect sessions launched below the checkout root.
use super::*;

/// Read the launch path and stored state only. An interrupted worker still recorded as running
/// is a blocker until the owner resolves it. No process enumeration or transcript access.
pub fn checkout_busy(profile: &Path, checkout: &Path) -> io::Result<bool> {
    if !profile.join("sessions").try_exists()? {
        return Ok(false);
    }
    #[cfg(unix)]
    let profile = private::existing_profile(profile)?;
    let root = profile.join("sessions");
    private::existing_directory(&root)?;
    for (i, entry) in root.read_dir()?.enumerate() {
        if i >= 4096 {
            return Err(invalid("Too many sessions to verify checkout activity"));
        }
        let entry = entry?;
        if entry
            .file_name()
            .to_str()
            .is_none_or(|v| Uuid::parse_str(v).is_err())
        {
            continue;
        }
        let dir = entry.path();
        private::existing_directory(&dir)?;
        let db = read_only(&dir.join("session.sqlite3"))?;
        let active: Option<Vec<u8>> = db
            .query_row(
                "SELECT cwd FROM session WHERE state IN ('starting','running','lost')",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        if let Some(bytes) = active {
            let cwd = PathBuf::from(serde_json::from_slice::<OsString>(&bytes)?);
            if cwd.starts_with(checkout) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}
