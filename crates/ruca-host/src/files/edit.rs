pub(super) mod bytes;
pub(super) mod staged;
#[cfg(windows)]
mod windows;
use super::{
    BINARY, DENIED, Fault, INVALID, MAX_EDIT_BYTES, UNREADABLE, binary_extension, bounded_bytes,
    safe_component,
};
use cap_std::fs::Dir;
use ruca_workspace::{Project, Store, canonical_path};
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    io::{Seek, Write},
    path::Path,
};

/// A missing file may only be restored where the owner separately allowed creation and editing.
pub(crate) struct EditPermissions {
    pub(super) protected: Vec<Handle>,
    registrations: std::collections::HashMap<String, Registration>,
}

struct Registration {
    project: Project,
    token: String,
    create: bool,
}
impl EditPermissions {
    pub fn open(
        store: &Store,
        edits: &crate::shares::Shares,
        creates: &crate::shares::Shares,
        credentials: &[Option<&Path>],
    ) -> anyhow::Result<Self> {
        let protected = validate_edits(&edits.0, store, credentials)?;
        let mut registrations = std::collections::HashMap::new();
        for edit in &edits.0 {
            let create = creates.0.iter().find(|c| c.id == edit.id);
            if let Some(create) = create {
                let same_root = super::dir_id(&edit.root)
                    .ok()
                    .zip(super::dir_id(&create.root).ok())
                    .is_some_and(|(a, b)| a == b);
                anyhow::ensure!(
                    same_root,
                    "Create and edit grants must identify the same directory"
                );
            }
            let project = store.get(&edit.project)?;
            let token = match store.grant_repo_settings(&project) {
                Ok(token) => token,
                // Explicitly signed writes retain their original eligibility. An archived
                // main checkout can still have an active linked worktree.
                Err(_) if create.is_none() => continue,
                Err(error) => return Err(error.into()),
            };
            registrations.insert(
                edit.id.clone(),
                Registration {
                    project,
                    token,
                    create: create.is_some(),
                },
            );
        }
        Ok(Self {
            protected,
            registrations,
        })
    }
    pub fn current(
        &self,
        store: &Store,
        share: &crate::shares::Share,
        create: bool,
    ) -> Result<(), Fault> {
        let entry = self
            .registrations
            .get(&share.id)
            .filter(|entry| !create || entry.create)
            .ok_or(DENIED)?;
        if store
            .repo_settings_grant_active(&entry.project, &entry.token)
            .map_err(|_| DENIED)?
        {
            Ok(())
        } else {
            Err(DENIED)
        }
    }
}

/// Compare directories by handle so alternate casing and short names do not change containment.
pub(super) fn within(path: &Path, root: &Handle) -> anyhow::Result<bool> {
    for parent in path.ancestors() {
        if Handle::from_path(parent)? == *root {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn validate_edits(
    edits: &[crate::shares::Share],
    store: &Store,
    credentials: &[Option<&Path>],
) -> anyhow::Result<Vec<Handle>> {
    validate_scopes(edits, store, credentials, false)
}
pub(crate) fn validate_scopes(
    edits: &[crate::shares::Share],
    store: &Store,
    credentials: &[Option<&Path>],
    include_archived: bool,
) -> anyhow::Result<Vec<Handle>> {
    if edits.is_empty() {
        return Ok(Vec::new());
    }
    let profile = canonical_path(store.profile_dir())?;
    let profile_root = Handle::from_path(&profile)?;
    let mut secret_dirs = Vec::new();
    for file in credentials.iter().flatten() {
        let abs = std::path::absolute(file)?;
        // New pairing files do not exist yet. Existing credential symlinks also protect their target.
        for path in std::iter::once(abs.clone()).chain(
            abs.try_exists()?
                .then(|| canonical_path(&abs))
                .transpose()?,
        ) {
            let parent = path
                .parent()
                .ok_or_else(|| anyhow::anyhow!("Invalid host credential path"))?;
            secret_dirs.push(canonical_path(parent)?);
        }
    }
    for share in edits {
        let id = Handle::from_path(&share.path)?;
        anyhow::ensure!(
            !within(&profile, &id)?,
            "Editable workspace contains the ruca host profile"
        );
        if within(&share.path, &profile_root)? {
            // A managed linked checkout is the only project data placed inside the profile.
            let (row, _, _) = share
                .registered(store, include_archived)
                .map_err(|_| anyhow::anyhow!("Inactive worktree"))?;
            let managed = Handle::from_path(profile.join("worktrees"))?;
            anyhow::ensure!(
                !row.is_main && within(&share.path, &managed)?,
                "Cannot edit a private profile directory"
            );
        }
        for parent in &secret_dirs {
            anyhow::ensure!(
                !within(parent, &id)?,
                "Move host credentials outside the editable worktree"
            );
        }
        for parent in share.path.ancestors() {
            let dir = Dir::open_ambient_dir(parent, cap_std::ambient_authority())?;
            anyhow::ensure!(
                parent
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_none_or(valid_edit_name)
                    && !git_admin(&dir)
                        .map_err(|_| anyhow::anyhow!("Could not inspect worktree ancestry"))?,
                "Cannot edit Git administrative directories"
            );
        }
    }
    let mut protected = vec![profile_root];
    for path in secret_dirs {
        let handle = Handle::from_path(path)?;
        if !protected.contains(&handle) {
            protected.push(handle);
        }
    }
    Ok(protected)
}

// Refuse recognized Git stores even when the directory has a custom name (e.g. --separate-git-dir).
pub(super) fn git_admin(dir: &Dir) -> Result<bool, Fault> {
    let has = |name| match dir.symlink_metadata(name) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(DENIED),
    };
    Ok(has("HEAD")? && (has("objects")? || has("commondir")?))
}
pub(crate) fn valid_edit_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON" | "AUX" | "PRN" | "NUL" | "CLOCK$" | "CONIN$" | "CONOUT$"
    ) || stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|s| {
            matches!(
                s,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        });
    // Alternate DOS names and HFS-ignored characters can alias a protected entry.
    safe_component(name)
        && !reserved
        && !name.contains(['<', '>', '"', '|', '?', '*'])
        && !stem
            .rsplit_once('~')
            .is_some_and(|(_, s)| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        && !name.chars().any(|c| {
            c.is_control()
                || matches!(c,
           '\u{200c}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{206a}'..='\u{206f}'|'\u{feff}')
        })
}
pub(super) use ruca_transport::catalog::disk_signature;
fn conflict(kind: &str) -> Value {
    json!({"ok":false,"diskConflict":kind})
}

pub(super) fn replace(
    dir: &Dir,
    name: &str,
    params: &Value,
    baseline: Option<&super::read_baseline::Version>,
    recheck: impl Fn() -> Result<(), Fault>,
    authorize_restore: impl Fn() -> Result<(), Fault>,
) -> Result<Value, Fault> {
    let content = params["content"].as_str().ok_or(INVALID)?;
    let pre = params
        .get("diskPrecondition")
        .map(|v| v.as_object().ok_or(INVALID))
        .transpose()?;
    let signature = if baseline.is_none() {
        Some(
            pre.and_then(|p| p.get("expectedSignature"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && s.len() <= 64)
                .ok_or(INVALID)?,
        )
    } else {
        None
    };
    if params
        .get("expectedExecutionHostId")
        .is_some_and(|v| v != "local")
        || params.get("expectedSshTargetId").is_some()
        || params.get("expectedSshConnectionGeneration").is_some()
        || pre
            .and_then(|p| p.get("allowMissing"))
            .is_some_and(|v| !v.is_boolean())
        || pre
            .and_then(|p| p.get("requireLosslessUtf8"))
            .is_some_and(|v| !v.is_boolean())
        || content.len() > MAX_EDIT_BYTES
        || content.as_bytes().contains(&0)
        || binary_extension(name)
    {
        return Err(INVALID);
    }
    match dir.symlink_metadata(name) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if pre
                .and_then(|p| p.get("allowMissing"))
                .and_then(Value::as_bool)
                != Some(true)
            {
                return Ok(conflict("missing"));
            }
            authorize_restore()?;
            recheck()?;
            // Publish the fully written inode only if the basename is still absent.
            let published = super::create::publish(
                dir,
                name,
                |mut f| f.write_all(content.as_bytes()),
                || {
                    authorize_restore()?;
                    recheck()
                },
            );
            return match published {
                Ok(()) => {
                    recheck()?;
                    Ok(json!({"ok":true}))
                }
                Err(("already_exists", _)) => Ok(conflict("changed")),
                Err(error) => Err(error),
            };
        }
        Err(_) => return Err(UNREADABLE),
        _ => (),
    }
    replace_existing(
        dir,
        name,
        recheck,
        |current| {
            let bytes = bounded_bytes(current.as_file(), MAX_EDIT_BYTES)?;
            if bytes.len() > MAX_EDIT_BYTES {
                return Err(("file_too_large", "Inline edit limit is 128 KiB"));
            }
            if baseline.is_some_and(|version| !version.matches(current, &bytes)) {
                return Ok(Comparison::Conflict("changed"));
            }
            let Ok(text) = std::str::from_utf8(&bytes) else {
                return Ok(Comparison::Conflict("not-utf8"));
            };
            if text.as_bytes().contains(&0) {
                return Err(BINARY);
            }
            if text == content {
                return Ok(Comparison::Identical);
            }
            if signature.is_some_and(|s| s != disk_signature(text)) {
                return Ok(Comparison::Conflict("changed"));
            }
            Ok(Comparison::Replace(bytes))
        },
        |f| f.write_all(content.as_bytes()).map_err(|_| UNREADABLE),
        |f, bytes| Ok(bytes == bounded_bytes(f, MAX_EDIT_BYTES)?),
    )
}

enum Comparison<T> {
    Identical,
    Conflict(&'static str),
    Replace(T),
}

fn replace_existing<T>(
    dir: &Dir,
    name: &str,
    recheck: impl Fn() -> Result<(), Fault>,
    compare: impl FnOnce(&Handle) -> Result<Comparison<T>, Fault>,
    write: impl FnOnce(&mut cap_std::fs::File) -> Result<(), Fault>,
    unchanged: impl FnOnce(&std::fs::File, T) -> Result<bool, Fault>,
) -> Result<Value, Fault> {
    let current = Handle::from_file(super::single_regular(dir, name, true)?.into_std())
        .map_err(|_| UNREADABLE)?;
    let mut file = current.as_file();
    let locked = file.try_lock();
    if let Err(e) = locked {
        return match e {
            std::fs::TryLockError::WouldBlock => Ok(conflict("changed")),
            _ => Err(UNREADABLE),
        };
    }
    let check_name = || -> Result<bool, Fault> {
        recheck()?;
        let now = super::single_regular(dir, name, false)?;
        Ok(Handle::from_file(now.into_std()).map_err(|_| UNREADABLE)? == current)
    };
    let before = match compare(&current)? {
        Comparison::Identical => {
            return Ok(if check_name()? {
                json!({"ok":true,"unchanged":true})
            } else {
                conflict("changed")
            });
        }
        Comparison::Conflict(c) => return Ok(conflict(c)),
        Comparison::Replace(before) => before,
    };
    #[cfg(windows)]
    let mut temp = windows::Stage::new(dir)?;
    #[cfg(not(windows))]
    let mut temp = cap_tempfile::TempFile::new(dir).map_err(|_| UNREADABLE)?;
    ruca_workspace::file_metadata::preserve(file, temp.as_file()).map_err(|_| UNREADABLE)?;
    write(temp.as_file_mut())?;
    temp.as_file().sync_all().map_err(|_| UNREADABLE)?;
    file.rewind().map_err(|_| UNREADABLE)?;
    if !unchanged(file, before)? || !check_name()? {
        return Ok(conflict("changed"));
    }
    #[cfg(windows)]
    temp.replace(name, current, recheck)?;
    #[cfg(not(windows))]
    temp.replace(name).map_err(|_| UNREADABLE)?;
    Ok(json!({"ok":true}))
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::super::dir_id;
    use super::*;
    use ruca_workspace::ProjectKind;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn edit_grants_exclude_profile_credentials_and_git_ancestry() -> anyhow::Result<()> {
        let tmp = tempdir()?;
        let profile = tmp.path().join("profile");
        let project = tmp.path().join("project");
        let nested = profile.join("private");
        let admin = project.join(".git/hooks");
        for p in [&nested, &admin] {
            fs::create_dir_all(p)?;
        }
        let store = Store::new(profile.clone());
        for p in [tmp.path(), &profile, &project, &nested, &admin] {
            store.add_as(p, ProjectKind::Folder)?;
        }
        let check = |path: &Path, token: Option<&Path>| -> anyhow::Result<()> {
            validate_edits(
                &crate::shares::Shares::open(&store, &[path.to_owned()])?.0,
                &store,
                &[token, None, None, None],
            )
            .map(drop)
        };
        assert!(check(tmp.path(), None).is_err());
        assert!(check(&profile, None).is_err());
        assert!(check(&nested, None).is_err());
        assert!(check(&admin, None).is_err());
        assert!(check(&project, Some(&project.join("host.link"))).is_err());
        check(&project, Some(&profile.join("host.link")))?;
        #[cfg(unix)]
        {
            let link = tmp.path().join("outside.link");
            fs::write(project.join("token"), "fake fixture")?;
            std::os::unix::fs::symlink(project.join("token"), &link)?;
            assert!(check(&project, Some(&link)).is_err());
        }
        Ok(())
    }

    #[test]
    fn save_replaces_a_locked_unicode_path_and_leaves_no_stage_on_conflict() -> anyhow::Result<()> {
        let root = tempdir()?;
        let dir = Dir::open_ambient_dir(root.path(), cap_std::ambient_authority())?;
        let leaf = "plain 자료.txt";
        dir.write(leaf, "first")?;
        let request = |text: &str| json!({"content":text,"diskPrecondition":{"expectedSignature":disk_signature("first")}});
        let initial = replace(
            &dir,
            leaf,
            &request("changed"),
            None,
            || Ok(()),
            || Err(DENIED),
        )
        .unwrap();
        assert_eq!(initial["ok"], true);
        assert_eq!(dir.read(leaf)?, b"changed");
        assert_eq!(dir.entries()?.count(), 1);
        let stale = replace(
            &dir,
            leaf,
            &request("stale"),
            None,
            || Ok(()),
            || Err(DENIED),
        )
        .unwrap();
        assert_eq!(stale, conflict("changed"));
        assert_eq!(dir.read(leaf)?, b"changed");
        assert_eq!(dir.entries()?.count(), 1);
        let newer = json!({"content":"not admitted","diskPrecondition":{"expectedSignature":disk_signature("changed")}});
        assert_eq!(
            replace(&dir, leaf, &newer, None, || Err(DENIED), || Err(DENIED)),
            Err(DENIED)
        );
        assert_eq!(dir.read(leaf)?, b"changed");
        assert_eq!(dir.entries()?.count(), 1);
        Ok(())
    }

    #[test]
    fn guarded_restore_never_overwrites_a_file_created_during_staging() -> anyhow::Result<()> {
        let tmp = tempdir()?;
        let dir = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority())?;
        let req = json!({"content":"candidate","diskPrecondition":{"expectedSignature":disk_signature("old"),"allowMissing":true}});
        let checks = std::cell::Cell::new(0);
        let current = || {
            checks.set(checks.get() + 1);
            if checks.get() == 2 {
                dir.write("race", "external winner").map_err(|_| DENIED)?;
            }
            Ok(())
        };
        let reply = replace(&dir, "race", &req, None, current, || Ok(())).unwrap();
        assert_eq!(reply, conflict("changed"));
        assert_eq!(dir.read("race")?, b"external winner");
        assert_eq!(dir.entries()?.count(), 1);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn stale_parent_leaves_both_files_intact() -> anyhow::Result<()> {
        let tmp = tempdir()?;
        let parent = tmp.path().join("parent");
        let moved = tmp.path().join("moved");
        fs::create_dir(&parent)?;
        fs::write(parent.join("file"), "before")?;
        let dir = Dir::open_ambient_dir(&parent, cap_std::ambient_authority())?;
        let save = json!({"content":"new","diskPrecondition":{"expectedSignature":disk_signature("before")}});
        assert_eq!(
            replace(
                &dir,
                "file",
                &json!({"content":"new"}),
                None,
                || Ok(()),
                || Err(DENIED)
            ),
            Err(INVALID)
        );
        let reparsed = || {
            fs::rename(&parent, &moved).map_err(|_| DENIED)?;
            fs::create_dir(&parent).map_err(|_| DENIED)?;
            fs::write(parent.join("file"), "private").map_err(|_| DENIED)?;
            let now =
                Dir::open_ambient_dir(&parent, cap_std::ambient_authority()).map_err(|_| DENIED)?;
            if dir_id(&now)? != dir_id(&dir)? {
                return Err(DENIED);
            }
            Ok(())
        };
        {
            assert_eq!(
                replace(&dir, "file", &save, None, reparsed, || Err(DENIED)),
                Err(DENIED)
            );
            assert_eq!(fs::read_to_string(moved.join("file"))?, "before");
            assert_eq!(fs::read_to_string(parent.join("file"))?, "private");
        }
        Ok(())
    }
}
