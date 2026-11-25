//! A reconnect can reuse only directories exclusively published by the original import.
use super::{BUSY, DENIED, Dir, Fault, INVALID, Scope, TTL, UNREADABLE, dir_id, hash, parts};
use same_file::Handle;
use serde_json::{Value, json};
use std::{collections::HashMap, io, sync::Mutex, time::Instant};

#[derive(Default)]
pub(super) struct Folders(Mutex<HashMap<(String, String), Plan>>);
struct Plan {
    proof: [u8; 32],
    outer: Handle,
    dirs: HashMap<String, Handle>,
    last: Instant,
}
pub(super) struct Binding<'a> {
    root: &'a str,
    proof: [u8; 32],
}
impl<'a> Binding<'a> {
    pub fn read(p: &'a Value) -> Result<Option<Self>, Fault> {
        if p.get("folderRoot").is_none() && p.get("folderProof").is_none() {
            return Ok(None);
        }
        let root = p["folderRoot"].as_str().ok_or(INVALID)?;
        clean(root)?;
        let key = p["folderProof"]
            .as_str()
            .filter(|s| hash(s))
            .ok_or(INVALID)?;
        let proof = ring::digest::digest(&ring::digest::SHA256, key.as_bytes())
            .as_ref()
            .try_into()
            .unwrap();
        Ok(Some(Self { root, proof }))
    }
}
fn clean(path: &str) -> Result<Vec<&str>, Fault> {
    let names = parts(path)?;
    if names.len() > 32 || path.contains('\\') || names.iter().any(|n| n.starts_with('.')) {
        return Err(INVALID);
    }
    Ok(names)
}
fn existing(scope: &Scope<'_>, names: &[&str]) -> Result<Dir, Fault> {
    scope.directory(names)?.ok_or(DENIED)
}
impl Plan {
    fn directory(
        &self,
        scope: &Scope<'_>,
        binding: &Binding<'_>,
        path: &[&str],
    ) -> Result<Dir, Fault> {
        let root = clean(binding.root)?;
        if self.proof != binding.proof || !path.starts_with(&root) {
            return Err(DENIED);
        }
        let first = root.len() - 1;
        let mut current = existing(scope, &root[..first])?;
        if dir_id(&current)? != self.outer {
            return Err(DENIED);
        }
        for i in first..path.len() {
            current = scope.child(&current, path[i])?.ok_or(DENIED)?;
            if self.dirs.get(&path[..=i].join("/")) != Some(&dir_id(&current)?) {
                return Err(DENIED);
            }
        }
        Ok(current)
    }
}
impl Folders {
    pub fn expire(&self) {
        if let Ok(mut all) = self.0.try_lock() {
            all.retain(|_, v| v.last.elapsed() < TTL)
        }
    }

    pub fn directory(
        &self,
        scope: &Scope<'_>,
        binding: &Binding<'_>,
        path: &[&str],
    ) -> Result<Dir, Fault> {
        let mut all = self.0.try_lock().map_err(|_| BUSY)?;
        let plan = all
            .get_mut(&(scope.share.id.clone(), binding.root.to_owned()))
            .filter(|p| p.last.elapsed() < TTL)
            .ok_or(DENIED)?;
        let dir = plan.directory(scope, binding, path)?;
        plan.last = Instant::now();
        Ok(dir)
    }

    pub fn create<'a>(
        &self,
        scope: impl Fn() -> Result<Scope<'a>, Fault>,
        p: &Value,
        _profile: &std::path::Path,
    ) -> Result<Value, Fault> {
        let binding = Binding::read(p)?.ok_or(INVALID)?;
        let verify = p
            .get("verifyOnly")
            .map(|v| v.as_bool().ok_or(INVALID))
            .transpose()?
            .unwrap_or(false);
        let path = p["relativePath"].as_str().ok_or(INVALID)?;
        let names = clean(path)?;
        let root = clean(binding.root)?;
        if !names.starts_with(&root) {
            return Err(DENIED);
        }
        let s = scope()?;
        let key = (s.share.id.clone(), binding.root.to_owned());
        let (name, parents) = names.split_last().ok_or(INVALID)?;
        let mut all = self.0.try_lock().map_err(|_| BUSY)?;
        all.retain(|_, v| v.last.elapsed() < TTL);
        if let Some(plan) = all.get_mut(&key) {
            if plan.proof != binding.proof {
                return Err(DENIED);
            }
            if plan.dirs.contains_key(path) {
                plan.directory(&s, &binding, &names)?;
                plan.last = Instant::now();
                return Ok(json!({"ok":true,"resumed":true}));
            }
            if plan.dirs.len() >= 120 {
                return Err(BUSY);
            }
        } else if names != root || all.len() >= 8 {
            return Err(DENIED);
        }
        if verify {
            return Err(DENIED);
        }
        let parent = if names == root {
            existing(&s, parents)?
        } else {
            all[&key].directory(&s, &binding, parents)?
        };
        // The outside parent can be an existing user directory; a receipt must allow its rename.
        let parent_id = crate::files::pin_directory(&parent)?;
        #[cfg(windows)]
        let private = {
            // Existing file-only clients can use their grants without creating a folder stage.
            let target = _profile.join("folder-upload-staging");
            let path = orca_sessions::owner_directory(&target).map_err(|_| DENIED)?;
            let dir =
                Dir::open_ambient_dir(&path, cap_std::ambient_authority()).map_err(|_| DENIED)?;
            let checked = orca_sessions::owner_directory(&target).map_err(|_| DENIED)?;
            if path != checked || Handle::from_path(&checked).map_err(|_| DENIED)? != dir_id(&dir)?
            {
                return Err(DENIED);
            }
            Some(dir)
        };
        #[cfg(not(windows))]
        let private: Option<Dir> = None;
        let pin = orca_workspace::file_import::publish_new_directory(
            &parent,
            name,
            private.as_ref(),
            || {
                let checked = (|| {
                    let current = scope()?;
                    let held = if names == root {
                        existing(&current, parents)?
                    } else {
                        all[&key].directory(&current, &binding, parents)?
                    };
                    if dir_id(&held)? != parent_id {
                        return Err(DENIED);
                    }
                    Ok(())
                })();
                checked.map_err(|(_, message)| {
                    io::Error::new(io::ErrorKind::PermissionDenied, message)
                })
            },
        )
        .map_err(super::create::creation_fault)?;
        let plan = all.entry(key).or_insert_with(|| Plan {
            proof: binding.proof,
            outer: parent_id,
            dirs: HashMap::new(),
            last: Instant::now(),
        });
        plan.dirs.insert(
            path.to_owned(),
            Handle::from_file(pin).map_err(|_| UNREADABLE)?,
        );
        plan.last = Instant::now();
        plan.directory(&scope()?, &binding, &names)?;
        Ok(json!({"ok":true,"resumed":false}))
    }
}
