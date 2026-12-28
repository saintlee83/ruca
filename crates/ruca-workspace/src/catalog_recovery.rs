//! What to do when `projects.json` cannot be read: say why, and replace a damaged file with
//! its backup or an empty list once its exact bytes are kept under another name.
use super::*;
use sha2::{Digest, Sha256};
use std::{io::Write, time::SystemTime};

pub(crate) const FILE: &str = "projects.json";
const BACKUP: &str = "projects.backup.json";

/// How every error about a catalog that cannot be read begins.
pub const UNREADABLE_CATALOG: &str = "Ruca cannot read its project list, projects.json.";

/// The exact content of a file the user was shown.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CatalogVersion([u8; 32]);

fn version(bytes: &[u8]) -> CatalogVersion {
    CatalogVersion(Sha256::digest(bytes).into())
}

#[derive(Clone, Debug)]
pub struct CatalogBackup {
    pub version: CatalogVersion,
    /// When a later save took this content's place.
    pub replaced_at: SystemTime,
    pub projects: usize,
}

#[derive(Clone, Debug)]
pub struct CatalogTrouble {
    pub path: PathBuf,
    pub reason: String,
    /// Set only for a damaged file: one from a newer Ruca, or one the system will not open,
    /// must not be replaced.
    pub damaged: Option<CatalogVersion>,
    pub backup: Option<CatalogBackup>,
}

fn unreadable(kind: ErrorKind, reason: &str) -> io::Error {
    io::Error::new(kind, format!("{UNREADABLE_CATALOG} {reason}"))
}

/// Why these bytes are no catalog this Ruca can use, and whether they are damaged.
fn decode(bytes: &[u8]) -> Result<Catalog, (bool, String)> {
    let error = match serde_json::from_slice::<Catalog>(bytes) {
        Ok(catalog) if catalog.version == 1 => return Ok(catalog),
        Ok(catalog) => format!("Its version is {}.", catalog.version),
        Err(e) => e.to_string(),
    };
    let saved = serde_json::from_slice::<serde_json::Value>(bytes).ok();
    let later = saved
        .as_ref()
        .and_then(|v| v["version"].as_u64())
        .is_some_and(|v| v > 1);
    // New settings are added without raising the version, so a name this build does not
    // know also means a newer Ruca.
    let unknown = saved.is_some()
        && (error.starts_with("unknown field") || error.starts_with("unknown variant"));
    if later || unknown {
        return Err((
            false,
            format!(
                "A newer version of Ruca saved it. {}",
                program::update_to("open it.")
            ),
        ));
    }
    Err((true, format!("The file is damaged: {error}")))
}

impl Store {
    /// The catalog with the bytes it was read from, or an empty one when there is no file.
    pub(crate) fn read_catalog(&self) -> io::Result<(Option<Vec<u8>>, Catalog)> {
        let bytes = match fs::read(self.directory.join(FILE)) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                let empty = Catalog {
                    version: 1,
                    ..Catalog::default()
                };
                return Ok((None, empty));
            }
            Err(e) => return Err(unreadable(e.kind(), &e.to_string())),
        };
        match decode(&bytes) {
            Ok(catalog) => Ok((Some(bytes), catalog)),
            Err((true, reason)) => Err(unreadable(
                ErrorKind::InvalidData,
                &format!("{reason}. The Ruca app can repair it."),
            )),
            Err((false, reason)) => Err(unreadable(ErrorKind::InvalidData, &reason)),
        }
    }

    /// Keep the content the next save replaces. A spare that cannot be written must not
    /// stop that save.
    pub(crate) fn keep_backup(&self, previous: &[u8]) {
        let kept = NamedTempFile::new_in(&self.directory).and_then(|mut file| {
            // Not synced: the catalog itself is, and this copy is checked before use.
            file.write_all(previous)?;
            file.persist(self.directory.join(BACKUP))?;
            Ok(())
        });
        drop(kept);
    }

    /// Why the catalog cannot be read and what can replace it; `None` when it can be read.
    pub fn catalog_trouble(&self) -> Option<CatalogTrouble> {
        let path = self.directory.join(FILE);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == ErrorKind::NotFound => return None,
            Err(e) => {
                return Some(CatalogTrouble {
                    path,
                    reason: format!("{e}. Check the file and its permissions."),
                    damaged: None,
                    backup: None,
                });
            }
        };
        let (damaged, reason) = decode(&bytes).err()?;
        Some(CatalogTrouble {
            path,
            reason,
            damaged: damaged.then(|| version(&bytes)),
            backup: damaged.then(|| self.catalog_backup()).flatten(),
        })
    }

    fn catalog_backup(&self) -> Option<CatalogBackup> {
        let path = self.directory.join(BACKUP);
        let bytes = fs::read(&path).ok()?;
        Some(CatalogBackup {
            version: version(&bytes),
            replaced_at: fs::metadata(&path).ok()?.modified().ok()?,
            projects: decode(&bytes).ok()?.projects.len(),
        })
    }

    /// Replace the `damaged` catalog with `backup`, or with an empty list, and return where
    /// its bytes were kept. Nothing is replaced if either file is not the one shown.
    pub fn repair_catalog(
        &self,
        damaged: CatalogVersion,
        backup: Option<CatalogVersion>,
    ) -> io::Result<PathBuf> {
        let changed = || {
            io::Error::other(
                "The project list or its backup changed after you opened this. Nothing was replaced.",
            )
        };
        let same = |name: &str, expected| match fs::read(self.directory.join(name)) {
            Ok(bytes) if version(&bytes) == expected => Ok(bytes),
            Ok(_) => Err(changed()),
            Err(e) if e.kind() == ErrorKind::NotFound => Err(changed()),
            Err(e) => Err(e),
        };
        let lock = self.catalog_lock()?;
        crate::reach::lock_catalog(&lock, false)?;
        let original = same(FILE, damaged)?;
        let replacement = match backup {
            Some(shown) => same(BACKUP, shown)?,
            // Nobody can tell whether plugins were off, and they run code.
            None => serde_json::to_vec_pretty(&Catalog {
                version: 1,
                plugins_disabled: true,
                ..Catalog::default()
            })?,
        };
        let kept = self
            .directory
            .join(format!("projects.unreadable-{}.json", uuid::Uuid::new_v4()));
        let mut file = NamedTempFile::new_in(&self.directory)?;
        file.write_all(&original)?;
        file.as_file().sync_all()?;
        file.persist_noclobber(&kept)?;
        // An editor does not take the lock.
        same(FILE, damaged)?;
        self.replace_catalog(&replacement)?;
        Ok(kept)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A profile that saved one project, then a second.
    fn profile() -> io::Result<(tempfile::TempDir, Store, PathBuf)> {
        let temp = tempfile::tempdir()?;
        let store = Store::new(temp.path().join("profile"));
        for name in ["one", "two"] {
            let folder = temp.path().join(name);
            fs::create_dir(&folder)?;
            store.add_as(&folder, ProjectKind::Folder)?;
        }
        let file = store.profile_dir().join(FILE);
        Ok((temp, store, file))
    }

    fn kept(store: &Store) -> io::Result<Vec<PathBuf>> {
        Ok(fs::read_dir(store.profile_dir())?
            .collect::<io::Result<Vec<_>>>()?
            .into_iter()
            .map(|e| e.path())
            .filter(|p| p.to_string_lossy().contains("projects.unreadable-"))
            .collect())
    }

    #[test]
    fn a_damaged_catalog_is_kept_and_its_last_backup_restored() -> io::Result<()> {
        let (_temp, store, file) = profile()?;
        assert!(store.catalog_trouble().is_none());
        let backup = store.profile_dir().join(BACKUP);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&backup)?.permissions().mode() & 0o077, 0);
        }
        let saved = fs::read(&backup)?;
        let broken = b"{\"version\": 1, \xff";
        fs::write(&file, broken)?;
        // A refused save leaves both files alone.
        let error = store.remove(Path::new("/nowhere")).unwrap_err().to_string();
        assert!(error.starts_with(UNREADABLE_CATALOG), "{error}");
        assert_eq!(fs::read(&file)?, broken);
        assert_eq!(fs::read(&backup)?, saved);

        let trouble = store.catalog_trouble().unwrap();
        assert_eq!(trouble.path, file);
        let copy = trouble.backup.unwrap();
        assert_eq!(copy.projects, 1);
        let place = store.repair_catalog(trouble.damaged.unwrap(), Some(copy.version))?;
        assert_eq!(fs::read(place)?, broken);
        assert_eq!(fs::read(&file)?, saved);
        assert_eq!(store.list()?[0].name, "one");
        assert!(store.catalog_trouble().is_none());
        Ok(())
    }

    #[test]
    fn an_empty_list_can_replace_a_damaged_catalog_without_a_readable_backup() -> io::Result<()> {
        let (_temp, store, file) = profile()?;
        fs::write(&file, b"")?;
        fs::write(store.profile_dir().join(BACKUP), b"also broken")?;
        let trouble = store.catalog_trouble().unwrap();
        assert!(trouble.backup.is_none());
        let place = store.repair_catalog(trouble.damaged.unwrap(), None)?;
        assert_eq!(fs::read(place)?, b"");
        assert!(store.list()?.is_empty() && !store.plugin_system_enabled()?);
        Ok(())
    }

    #[test]
    fn nothing_is_replaced_after_either_file_changed() -> io::Result<()> {
        let (_temp, store, file) = profile()?;
        let good = fs::read(&file)?;
        fs::write(&file, b"bad")?;
        let shown = store.catalog_trouble().unwrap();
        let (damaged, copy) = (shown.damaged.unwrap(), shown.backup.unwrap().version);
        fs::write(&file, &good)?;
        for choice in [Some(copy), None] {
            assert!(store.repair_catalog(damaged, choice).is_err());
            assert_eq!(fs::read(&file)?, good);
        }
        fs::write(&file, b"bad")?;
        fs::write(store.profile_dir().join(BACKUP), &good)?;
        assert!(store.repair_catalog(damaged, Some(copy)).is_err());
        fs::remove_file(&file)?;
        assert!(store.repair_catalog(damaged, None).is_err());
        assert!(!file.exists());
        assert!(kept(&store)?.is_empty());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_damaged_catalog_that_cannot_be_kept_is_not_replaced() -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let (_temp, store, file) = profile()?;
        fs::write(&file, b"bad")?;
        let damaged = store.catalog_trouble().unwrap().damaged.unwrap();
        let mode = |mode| fs::set_permissions(store.profile_dir(), PermissionsExt::from_mode(mode));
        mode(0o500)?;
        // The superuser may write anywhere.
        let writable = fs::write(store.profile_dir().join("probe"), b"").is_ok();
        let refused = store.repair_catalog(damaged, None);
        mode(0o700)?;
        if !writable {
            assert!(refused.is_err());
            assert_eq!(fs::read(&file)?, b"bad");
        }
        Ok(())
    }

    #[test]
    fn a_catalog_from_a_newer_ruca_is_not_offered_for_repair() -> io::Result<()> {
        let (_temp, store, file) = profile()?;
        for text in [
            r#"{"version": 2, "projects": {"shape": "changed"}}"#,
            r#"{"version": 1, "projects": [], "future_setting": true}"#,
            r#"{"version": 1, "projects": [], "accounts": {"future-service": {}}}"#,
        ] {
            fs::write(&file, text)?;
            let trouble = store.catalog_trouble().unwrap();
            assert!(trouble.damaged.is_none() && trouble.backup.is_none());
            assert!(trouble.reason.contains("Update Ruca"), "{}", trouble.reason);
            assert!(
                store
                    .list()
                    .unwrap_err()
                    .to_string()
                    .contains("Update Ruca")
            );
        }
        // Cut short, it is damaged whatever its first names are.
        fs::write(&file, r#"{"version": 1, "future_setting": tr"#)?;
        assert!(store.catalog_trouble().unwrap().damaged.is_some());
        // The system refusing to open it says nothing about its content.
        fs::remove_file(&file)?;
        fs::create_dir(&file)?;
        assert!(store.catalog_trouble().unwrap().damaged.is_none());
        Ok(())
    }

    #[test]
    fn a_save_goes_through_when_its_backup_cannot_be_written() -> io::Result<()> {
        let (temp, store, _) = profile()?;
        let backup = store.profile_dir().join(BACKUP);
        fs::remove_file(&backup)?;
        fs::create_dir(&backup)?;
        store.remove(&temp.path().join("one"))?;
        assert_eq!(store.list()?.len(), 1);
        Ok(())
    }
}
