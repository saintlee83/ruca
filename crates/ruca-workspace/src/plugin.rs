mod catalog;
use crate::{Store, invalid};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, File, OpenOptions},
};
pub use catalog::WorkerTree;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

impl Store {
    pub fn plugin_system_enabled(&self) -> io::Result<bool> {
        Ok(!self.catalog()?.plugins_disabled)
    }

    pub fn set_plugin_system_enabled(&self, enabled: bool) -> io::Result<()> {
        self.change_catalog(|catalog| {
            catalog.plugins_disabled = !enabled;
            Ok(())
        })
    }

    /// Reject a stale paired toggle while holding the same catalog lock used
    /// for local enablement and worker admission.
    pub fn set_plugin_system_enabled_if(&self, expected: bool, enabled: bool) -> io::Result<()> {
        self.change_catalog_if(|catalog| {
            if catalog.plugins_disabled == expected {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Review the current plugin switch",
                ));
            }
            catalog.plugins_disabled = !enabled;
            Ok(((), expected != enabled))
        })
    }

    /// Hold admission through the worker's commit so a completed disable also drains active calls.
    pub fn with_plugins_enabled<T>(
        &self,
        activate: impl FnOnce() -> io::Result<T>,
    ) -> io::Result<T> {
        let lock = self.catalog_lock()?;
        crate::reach::lock_catalog(&lock, true)?;
        if !self.plugin_system_enabled()? {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Plugin system is disabled",
            ));
        }
        activate()
    }
}

pub struct PluginFolder(Dir);
impl PluginFolder {
    pub fn open(path: &Path) -> io::Result<Self> {
        Ok(Self(Dir::open_ambient_dir(path, ambient_authority())?))
    }
    /// Open the chosen package by handle. The final directory and every package artifact
    /// must be real entries, even if a concurrent rename replaces a checked name.
    pub fn open_worker(path: &Path) -> io::Result<(PathBuf, Self)> {
        let requested = std::path::absolute(path)?;
        let name = requested
            .file_name()
            .ok_or_else(|| invalid("Choose a worker package directory"))?;
        let path = crate::canonical_path(requested.parent().unwrap())?.join(name);
        let volume = path.ancestors().last().unwrap();
        let mut dir = Dir::open_ambient_dir(volume, ambient_authority())?;
        for component in path.strip_prefix(volume).unwrap().iter() {
            dir = open_worker_dir(&dir, component)?;
        }
        Ok((path, Self(dir)))
    }
    pub fn read(&self, path: &str) -> io::Result<Vec<u8>> {
        if path.is_empty()
            || path.len() > 1024
            || path.contains(['\\', ':'])
            || Path::new(path)
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err(invalid("Invalid plugin artifact path"));
        }
        // The capability root also confines symlink targets while opening the file.
        let mut opts = cap_std::fs::OpenOptions::new();
        opts.read(true);
        #[cfg(unix)]
        cap_std::fs::OpenOptionsExt::custom_flags(&mut opts, libc::O_NONBLOCK);
        let file = self.0.open_with(path, &opts);
        read_artifact(file.map_err(|e| missing(path, e))?)
    }
    pub fn json(&self, path: &str) -> io::Result<Value> {
        parsed(path, &self.read(path)?)
    }

    pub fn worker_manifest(&self) -> io::Result<Value> {
        let bytes = read_worker_file(&self.0, MANIFEST).map_err(|e| missing(MANIFEST, e))?;
        parsed(MANIFEST, &bytes)
    }

    /// Snapshot candidate ES modules, including modules first imported dynamically at runtime.
    pub fn worker_sources(&self) -> io::Result<BTreeMap<String, String>> {
        let mut snapshot = WorkerFiles::default();
        snapshot.collect(&self.0, "", 0)?;
        Ok(snapshot.sources)
    }
}

const MANIFEST: &str = "orca-plugin.json";

/// Names the file that is not there: the user chose only its folder.
fn missing(path: &str, e: io::Error) -> io::Error {
    if e.kind() != io::ErrorKind::NotFound {
        return e;
    }
    let message = if path == MANIFEST {
        "No readable orca-plugin.json was found. Choose the plugin's root folder.".to_owned()
    } else {
        format!("{path} is missing from the plugin's folder.")
    };
    io::Error::new(e.kind(), message)
}

fn parsed(path: &str, bytes: &[u8]) -> io::Result<Value> {
    serde_json::from_slice(bytes).map_err(|e| invalid(format!("{path} is not valid JSON: {e}")))
}

#[derive(Default)]
struct WorkerFiles {
    sources: BTreeMap<String, String>,
    entries: usize,
    total: usize,
}

impl WorkerFiles {
    fn collect(&mut self, dir: &Dir, prefix: &str, depth: usize) -> io::Result<()> {
        for entry in dir.entries()? {
            self.entries += 1;
            if self.entries > 2048 {
                return Err(invalid("Worker package exceeds 2048 directory entries"));
            }
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if name.starts_with('.') || name.eq_ignore_ascii_case("node_modules") {
                continue;
            }
            let ty = entry.file_type()?;
            if ty.is_symlink() {
                return Err(invalid("Worker package contains a symbolic link"));
            }
            let path = format!("{prefix}{name}");
            if path.len() > 1024 {
                return Err(invalid("Worker package path exceeds 1024 bytes"));
            }
            if ty.is_dir() {
                if depth >= 24 {
                    return Err(invalid("Worker package exceeds 24 directory levels"));
                }
                self.collect(
                    &open_worker_dir(dir, name.as_ref())?,
                    &format!("{path}/"),
                    depth + 1,
                )?;
            } else if name.ends_with(".js") || name.ends_with(".mjs") {
                if self.sources.len() >= 128 || !ty.is_file() {
                    return Err(invalid(
                        "Worker package requires at most 128 regular ES modules",
                    ));
                }
                let bytes = read_worker_file(dir, name)?;
                self.total += bytes.len();
                if self.total > 4 * 1024 * 1024 {
                    return Err(invalid("Worker sources exceed 4 MiB"));
                }
                let source =
                    String::from_utf8(bytes).map_err(|_| invalid("Worker module must be UTF-8"))?;
                self.sources.insert(path, source);
            }
        }
        Ok(())
    }
}

fn read_worker_file(dir: &Dir, name: &str) -> io::Result<Vec<u8>> {
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    cap_std::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
    let file = dir.open_with(name, &options)?;
    #[cfg(windows)]
    reject_reparse(&file.metadata()?)?;
    read_artifact(file)
}

fn open_worker_dir(dir: &Dir, name: &OsStr) -> io::Result<Dir> {
    let child = dir.open_dir_nofollow(name)?;
    #[cfg(windows)]
    reject_reparse(&child.dir_metadata()?)?;
    Ok(child)
}

#[cfg(windows)]
fn reject_reparse(metadata: &cap_std::fs::Metadata) -> io::Result<()> {
    use cap_std::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(invalid(
            "Worker packages cannot contain Windows reparse points",
        ));
    }
    Ok(())
}

fn read_artifact(file: File) -> io::Result<Vec<u8>> {
    if !file.metadata()?.is_file() {
        return Err(invalid("Expected a regular plugin file"));
    }
    let mut bytes = Vec::new();
    file.take(1024 * 1024 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > 1024 * 1024 {
        return Err(invalid("Plugin artifact exceeds 1 MiB"));
    }
    Ok(bytes)
}
/// What a manifest contributes besides `known`, as names by kind, each bounded for display.
/// An empty list contributes nothing.
pub fn contributed(manifest: &Value, known: &[&str]) -> BTreeMap<String, Vec<String>> {
    let name = |item: &Value| {
        let keys = [
            "title", "label", "text", "name", "family", "locale", "key", "id", "on", "path",
        ];
        let text = item
            .as_str()
            .or_else(|| keys.iter().find_map(|key| item[key].as_str()))?;
        Some(text.chars().take(128).collect())
    };
    manifest["contributes"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(kind, items)| {
            !known.contains(&kind.as_str())
                && !items.is_null()
                && items.as_array().is_none_or(|items| !items.is_empty())
        })
        .take(32)
        .map(|(kind, items)| {
            let items = items.as_array().into_iter().flatten().take(32);
            let kind = kind.chars().take(128).collect();
            (kind, items.filter_map(name).collect())
        })
        .collect()
}

pub fn plugin_key(manifest: &Value) -> io::Result<String> {
    Ok(match manifest.get("publisher") {
        None => id(&manifest["id"])?.to_owned(),
        Some(publisher) => format!("{}.{}", id(publisher)?, id(&manifest["id"])?),
    })
}

pub(crate) fn id(value: &Value) -> io::Result<&str> {
    value
        .as_str()
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 128
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                && !s.starts_with('-')
                && !s.ends_with('-')
        })
        .ok_or_else(|| invalid("Invalid plugin identifier"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_activation_and_catalog_changes_share_one_process_lock() -> io::Result<()> {
        let profile = tempfile::tempdir()?;
        let store = Store::new(profile.path().to_owned());
        let writer = store.catalog_lock()?;
        store.with_plugins_enabled(|| {
            assert!(matches!(
                writer.try_lock(),
                Err(std::fs::TryLockError::WouldBlock)
            ));
            Ok(())
        })?;
        // A child spawning in another test can briefly inherit the released reader.
        crate::try_lock_settled(&writer)?;
        writer.unlock()?;
        store.set_plugin_system_enabled(false)?;
        let denied = store.with_plugins_enabled(|| -> io::Result<()> {
            panic!("worker admitted while disabled")
        });
        assert_eq!(denied.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        Ok(())
    }

    #[test]
    fn a_folder_that_is_no_plugin_is_refused_by_the_file_at_fault() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        let (_, plugin) = PluginFolder::open_worker(folder.path())?;
        for error in [plugin.worker_manifest(), plugin.json(MANIFEST)] {
            let error = error.unwrap_err().to_string();
            assert!(error.contains("Choose the plugin's root folder"), "{error}");
        }
        let error = plugin.json("themes/dawn.json").unwrap_err().to_string();
        assert_eq!(
            error,
            "themes/dawn.json is missing from the plugin's folder."
        );
        std::fs::write(folder.path().join(MANIFEST), "{")?;
        let error = plugin.worker_manifest().unwrap_err().to_string();
        assert!(
            error.starts_with("orca-plugin.json is not valid JSON"),
            "{error}"
        );
        Ok(())
    }

    #[test]
    fn the_catalog_is_replaced_while_it_is_being_read() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("profile"));
        store.set_plugin_system_enabled(true)?;
        let reader = std::fs::File::open(root.path().join("profile/projects.json"))?;
        let reading = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            drop(reader);
        });
        store.set_plugin_system_enabled(false)?;
        reading.join().unwrap();
        assert!(!store.plugin_system_enabled()?);
        Ok(())
    }
}
