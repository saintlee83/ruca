//! Owner-selected project skills. The installed directory is a real agent search path; a
//! private profile ledger distinguishes our own installs from unrelated project files.
mod bundle;
use bundle::{Bundle, MARKER};
use cap_fs_ext::{DirExt, MetadataExt};
use cap_std::{ambient_authority, fs::Dir};
use clap::{Args, Subcommand};
use ruca_workspace::{Store, canonical_path};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Args)]
pub struct Skills {
    /// Registered active worktree or its catalog selector.
    #[arg(long, global = true, default_value = "active")]
    worktree: PathBuf,
    #[command(subcommand)]
    action: Action,
}
#[derive(Subcommand)]
enum Action {
    /// Validate a local bundle and calculate its portable SHA-256.
    Inspect { path: PathBuf },
    /// List this profile's installs and their current on-disk status.
    List,
    /// Install a verified bundle into .agents/skills.
    Install {
        path: PathBuf,
        #[arg(long)]
        hash: String,
    },
    /// Replace the expected managed version with a verified local bundle.
    Update {
        path: PathBuf,
        #[arg(long)]
        hash: String,
        #[arg(long)]
        expected: String,
    },
    /// Remove an unchanged managed skill from this workspace.
    Remove {
        name: String,
        #[arg(long)]
        expected: String,
    },
}
fn bad(s: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, s)
}
fn safe(s: &str) -> bool {
    let stem = s
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    !s.is_empty()
        && !s.starts_with('.')
        && s.len() <= 160
        && !s.ends_with(['.', ' '])
        && !s.contains('~')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b' '))
        && !matches!(
            stem.as_str(),
            "CON" | "NUL" | "PRN" | "AUX" | "CLOCK$" | "CONIN$" | "CONOUT$"
        )
        && !stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|n| n.len() == 1 && n.bytes().all(|b| b.is_ascii_digit()))
}
fn skill_name(s: &str) -> bool {
    safe(s)
        && s.len() <= 64
        && !s.starts_with('-')
        && !s.ends_with('-')
        && !s.contains("--")
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
fn real(m: &cap_std::fs::Metadata) -> io::Result<()> {
    #[cfg(windows)]
    if cap_std::fs::MetadataExt::file_attributes(m) & 0x400 != 0 {
        return Err(bad("Skill paths cannot contain Windows reparse points"));
    }
    if m.is_symlink() {
        Err(bad("Skill paths cannot contain symbolic links"))
    } else {
        Ok(())
    }
}
fn child(dir: &Dir, name: &str) -> io::Result<Dir> {
    let sub = dir.open_dir_nofollow(name)?;
    real(&sub.dir_metadata()?)?;
    Ok(sub)
}
fn identity(dir: &Dir) -> io::Result<(u64, u64)> {
    let m = dir.dir_metadata()?;
    Ok((m.dev(), m.ino()))
}
fn open_path(path: &Path) -> io::Result<(PathBuf, Dir)> {
    let path = std::path::absolute(path)?;
    let leaf = path.file_name().ok_or_else(|| bad("Choose a directory"))?;
    let path = canonical_path(path.parent().ok_or_else(|| bad("Choose a directory"))?)?.join(leaf);
    let dir = absolute_dir(&path)?;
    Ok((path, dir))
}
fn absolute_dir(path: &Path) -> io::Result<Dir> {
    let volume = path
        .ancestors()
        .last()
        .ok_or_else(|| bad("Missing filesystem root"))?;
    let mut dir = Dir::open_ambient_dir(volume, ambient_authority())?;
    for n in path.strip_prefix(volume).map_err(io::Error::other)?.iter() {
        dir = child(
            &dir,
            n.to_str().ok_or_else(|| bad("Expected UTF-8 directory"))?,
        )?;
    }
    Ok(dir)
}
fn mkdir(dir: &Dir, name: &str) -> io::Result<()> {
    match dir.create_dir(name) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        r => r,
    }
}
fn exists(dir: &Dir, name: &str) -> io::Result<bool> {
    match dir.symlink_metadata(name) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

const SCRATCH: &str = ".ruca-managed-skills";
struct Root<'a> {
    store: &'a Store,
    project: ruca_workspace::Project,
    worktree: PathBuf,
    dir: Dir,
    scratch: Option<Dir>,
    path: PathBuf,
    id: String,
}
impl<'a> Root<'a> {
    fn open(
        store: &'a Store,
        selector: &Path,
        create: bool,
        mutating: bool,
    ) -> io::Result<Option<Self>> {
        let (project, ws) = super::resolve_workspace(store, selector)?;
        if !store
            .workspaces(&project, false)?
            .iter()
            .any(|w| w.path == ws.path)
        {
            return Err(bad("Expected an active workspace"));
        }
        let (root, dir) = open_path(&ws.path)?;
        let agent = root.join(".agents");
        let profile = canonical_path(store.profile_dir())?;
        if dirs::home_dir()
            .and_then(|p| canonical_path(&p).ok())
            .as_ref()
            == Some(&root)
            || root.ancestors().any(|p| {
                p.file_name()
                    .is_some_and(|n| n.eq_ignore_ascii_case(".git"))
            })
            || profile.starts_with(&agent)
            || (root.starts_with(&profile) && !root.starts_with(profile.join("worktrees")))
        {
            return Err(bad(
                "Choose a project worktree outside private configuration directories",
            ));
        }
        let (dev, ino) = identity(&dir)?;
        for p in store.list()? {
            if !p.path.try_exists()? {
                continue;
            }
            let (active, archived) = store.partition_workspaces(&p)?;
            for w in active.into_iter().chain(archived) {
                if w.path.starts_with(&agent) {
                    return Err(bad("The skills path overlaps another registered worktree"));
                }
            }
        }
        if create {
            mkdir(&dir, ".agents")?
        } else if !exists(&dir, ".agents")? {
            return Ok(None);
        }
        let agent_dir = child(&dir, ".agents")?;
        if exists(&agent_dir, ".git")? {
            return Err(bad("The skills directory is a nested Git checkout"));
        }
        if create {
            mkdir(&agent_dir, "skills")?
        } else if !exists(&agent_dir, "skills")? {
            return Ok(None);
        }
        let live = child(&agent_dir, "skills")?;
        if exists(&live, ".git")? {
            return Err(bad("The skills directory is a nested Git checkout"));
        }
        if mutating && !exists(&agent_dir, SCRATCH)? {
            let mut opts = cap_std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use cap_std::fs::DirBuilderExt;
                opts.mode(0o700);
            }
            #[cfg(not(unix))]
            let _ = &mut opts;
            if let Err(e) = agent_dir.create_dir_with(SCRATCH, &opts)
                && e.kind() != io::ErrorKind::AlreadyExists
            {
                return Err(e);
            }
        }
        let scratch = if exists(&agent_dir, SCRATCH)? {
            let scratch = child(&agent_dir, SCRATCH)?;
            if exists(&scratch, ".git")? {
                return Err(bad("Skill staging is a nested Git checkout"));
            }
            Some(scratch)
        } else {
            None
        };
        Ok(Some(Self {
            store,
            project,
            worktree: root.clone(),
            dir: live,
            scratch,
            path: agent.join("skills"),
            id: format!("{dev}:{ino}:{}", root.display()),
        }))
    }
    fn location(&self, entry: &str) -> io::Result<&Dir> {
        if entry.starts_with('.') {
            self.scratch
                .as_ref()
                .ok_or_else(|| bad("Missing skill staging directory"))
        } else {
            Ok(&self.dir)
        }
    }
    fn exists(&self, entry: &str) -> io::Result<bool> {
        if entry.starts_with('.') && self.scratch.is_none() {
            return Ok(false);
        }
        exists(self.location(entry)?, entry)
    }
    fn open_entry(&self, entry: &str) -> io::Result<Dir> {
        child(self.location(entry)?, entry)
    }
    fn check(&self) -> io::Result<()> {
        if !self
            .store
            .list()?
            .iter()
            .any(|p| p.path == self.project.path)
            || !self
                .store
                .workspaces(&self.project, false)?
                .iter()
                .any(|w| w.path == self.worktree)
        {
            return Err(bad("Workspace is no longer registered and active"));
        }
        if identity(&absolute_dir(&self.path)?)? != identity(&self.dir)? {
            return Err(bad("Workspace skills directory changed"));
        }
        if let Some(scratch) = &self.scratch
            && identity(&absolute_dir(&self.path.with_file_name(SCRATCH))?)? != identity(scratch)?
        {
            return Err(bad("Workspace skill staging directory changed"));
        }
        Ok(())
    }
    fn move_new(&self, from: &str, to: &str) -> io::Result<()> {
        self.check()?;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            rustix::fs::renameat_with(
                self.location(from)?,
                from,
                self.location(to)?,
                to,
                rustix::fs::RenameFlags::NOREPLACE,
            )
            .map_err(io::Error::from)
        }
        #[cfg(windows)]
        {
            use std::os::windows::{ffi::OsStrExt, fs::OpenOptionsExt};
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
                FILE_SHARE_WRITE, MoveFileExW,
            };
            // The native no-replace rename accepts absolute names. Keep each already-validated
            // ancestor open without share-delete so the name cannot be redirected during it.
            let mut pins = Vec::new();
            let scratch_path = self.path.with_file_name(SCRATCH);
            for p in self
                .path
                .ancestors()
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .chain(std::iter::once(scratch_path.as_path()))
            {
                let pinned = fs::OpenOptions::new()
                    .access_mode(0x80)
                    .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                    .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                    .open(p)?;
                use std::os::windows::fs::MetadataExt;
                if pinned.metadata()?.file_attributes() & 0x400 != 0 {
                    return Err(bad("Cannot pin a reparse point"));
                }
                pins.push(pinned);
            }
            self.check()?;
            let wide = |s: &str| {
                (if s.starts_with('.') {
                    self.path.with_file_name(SCRATCH)
                } else {
                    self.path.clone()
                })
                .join(s)
                .as_os_str()
                .encode_wide()
                .chain(Some(0))
                .collect::<Vec<_>>()
            };
            let from = wide(from);
            let to = wide(to);
            if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        {
            let _ = (from, to);
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "This platform has no supported exclusive skill directory rename",
            ))
        }
    }
}
fn ledger(store: &Store) -> io::Result<Connection> {
    fs::create_dir_all(store.profile_dir())?;
    let file = canonical_path(store.profile_dir())?.join("managed-skills.sqlite3");
    let mut opts = fs::OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    if let Err(e) = opts.open(&file)
        && e.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(e);
    }
    let db = Connection::open_with_flags(
        file,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(io::Error::other)?;
    db.busy_timeout(Duration::from_secs(5))
        .map_err(io::Error::other)?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS installs(root TEXT NOT NULL,name TEXT NOT NULL,claim TEXT NOT NULL UNIQUE, PRIMARY KEY(root,name));").map_err(io::Error::other)?;
    Ok(db)
}
fn verify(root: &Root, entry: &str, name: &str, claim: &str) -> io::Result<Bundle> {
    let dir = root.open_entry(entry)?;
    let data = Bundle::load(&dir, true)?;
    let marker = bundle::read(&dir, MARKER, 256)?;
    if data.name != name || marker != format!("{claim}\n{}\n", data.hash).as_bytes() {
        return Err(bad(
            "Managed skill has been edited or its ownership marker is missing",
        ));
    }
    Ok(data)
}

fn recover(root: &Root, name: &str, claim: &str, backup: &str) -> io::Result<()> {
    if !root.exists(backup)? {
        return Ok(());
    }
    verify(root, backup, name, claim)?;
    if exists(&root.dir, name)? {
        verify(root, name, name, claim)?;
        delete_checked(root, backup, name, claim)
    } else {
        root.move_new(backup, name)
    }
}

fn delete_checked(root: &Root, entry: &str, name: &str, claim: &str) -> io::Result<()> {
    let checked = root.open_entry(entry)?;
    let id = identity(&checked)?;
    verify(root, entry, name, claim)?;
    root.check()?;
    if identity(&root.open_entry(entry)?)? != id {
        return Err(bad("Moved skill changed before cleanup"));
    }
    checked.remove_open_dir_all()
}

fn change(
    store: &Store,
    selector: &Path,
    name: &str,
    expected: Option<&str>,
    new: Option<&Bundle>,
) -> io::Result<Value> {
    let install = expected.is_none() && new.is_some();
    let root = Root::open(store, selector, install, true)?
        .ok_or_else(|| bad("No managed skill directory"))?;
    if install && root.exists(name)? {
        return Err(bad("The target skill already exists"));
    }
    let mut db = ledger(store)?;
    if install {
        // Persist the ownership reservation before any publication so a crash never orphans a live skill.
        db.execute("INSERT OR IGNORE INTO installs(root,name,claim) VALUES(?1,?2,lower(hex(randomblob(16))))",params![root.id,name]).map_err(io::Error::other)?;
    }
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(io::Error::other)?;
    let claim: String = tx
        .query_row(
            "SELECT claim FROM installs WHERE root=?1 AND name=?2",
            params![root.id, name],
            |r| r.get(0),
        )
        .optional()
        .map_err(io::Error::other)?
        .ok_or_else(|| bad("Skill is not managed by this profile"))?;
    if claim.len() != 32 || !claim.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(bad("Invalid skill registry entry"));
    }
    let backup = format!(".ruca-{claim}-previous");
    recover(&root, name, &claim, &backup)?;
    let old = if install {
        if exists(&root.dir, name)? {
            return Err(bad("The target skill already exists"));
        }
        None
    } else {
        let prev = verify(&root, name, name, &claim)?;
        if expected != Some(prev.hash.as_str()) {
            return Err(bad("Installed skill no longer matches the expected hash"));
        }
        Some(prev)
    };
    let mut stage = None;
    if let Some(bundle) = new {
        let suffix: String = tx
            .query_row("SELECT lower(hex(randomblob(12)))", [], |r| r.get(0))
            .map_err(io::Error::other)?;
        let key = format!(".ruca-{claim}-{suffix}");
        root.location(&key)?.create_dir(&key)?;
        let dir = root.open_entry(&key)?;
        let id = identity(&dir)?;
        let written = bundle
            .write(&dir, &claim)
            .and_then(|_| verify(&root, &key, name, &claim).map(drop));
        if let Err(e) = written {
            if identity(&root.open_entry(&key)?)? == id {
                dir.remove_open_dir_all()?;
            }
            return Err(e);
        }
        stage = Some(key);
    }
    let update = (|| -> io::Result<()> {
        if let Some(old) = &old {
            root.move_new(name, &backup)?;
            // The moved entry must still be exactly the owned version, including every asset.
            if !verify(&root, &backup, name, &claim).is_ok_and(|v| v.hash == old.hash) {
                root.move_new(&backup, name)?;
                return Err(bad("The installed skill changed during replacement"));
            }
        }
        if let Some(stage) = &stage
            && let Err(e) = root.move_new(stage, name)
        {
            if old.is_some() && !exists(&root.dir, name)? {
                root.move_new(&backup, name)?;
            }
            return Err(e);
        }
        if old.is_some() {
            delete_checked(&root, &backup, name, &claim)?;
        }
        if new.is_none() {
            tx.execute(
                "DELETE FROM installs WHERE root=?1 AND name=?2",
                params![root.id, name],
            )
            .map_err(io::Error::other)?;
        }
        Ok(())
    })();
    if let Some(stage) = &stage
        && root.exists(stage)?
    {
        delete_checked(&root, stage, name, &claim)?;
    }
    update?;
    tx.commit().map_err(io::Error::other)?;
    Ok(match new {
        Some(v) => {
            json!({"name":name,"sha256":v.hash,"path":root.path.join(name),"installed":true})
        }
        None => json!({"name":name,"removed":true}),
    })
}

fn list(store: &Store, selector: &Path) -> io::Result<Value> {
    let Some(root) = Root::open(store, selector, false, false)? else {
        return Ok(json!([]));
    };
    if !store
        .profile_dir()
        .join("managed-skills.sqlite3")
        .try_exists()?
    {
        return Ok(json!([]));
    }
    let db = ledger(store)?;
    let mut stmt = db
        .prepare("SELECT name,claim FROM installs WHERE root=?1 ORDER BY name LIMIT 1025")
        .map_err(io::Error::other)?;
    let rows = stmt
        .query_map([&root.id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(io::Error::other)?;
    let mut out = Vec::new();
    for (index, row) in rows.enumerate() {
        if index == 1024 {
            return Err(bad("Workspace has more than 1024 managed skill records"));
        }
        let (name, claim) = row.map_err(io::Error::other)?;
        if !skill_name(&name) || claim.len() != 32 || !claim.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(bad("Invalid skill registry entry"));
        }
        let previous = format!(".ruca-{claim}-previous");
        if root.exists(&previous)? {
            out.push(json!({"name":name,"status":"recovery-pending"}));
            continue;
        }
        if !exists(&root.dir, &name)? {
            continue;
        }
        // Reading the sealed metadata is enough to list. Update/remove independently re-hash all files.
        let marker = child(&root.dir, &name)
            .and_then(|d| bundle::read(&d, MARKER, 256))
            .ok();
        let hash = marker
            .as_deref()
            .and_then(|v| std::str::from_utf8(v).ok())
            .and_then(|text| {
                let mut lines = text.lines();
                (lines.next() == Some(claim.as_str()))
                    .then(|| lines.next())
                    .flatten()
            });
        if let Some(hash) = hash {
            out.push(
                json!({"name":name,"sha256":hash,"status":"managed","path":root.path.join(&name)}),
            )
        }
    }
    Ok(json!(out))
}
impl Skills {
    pub fn run(self, store: &Store, json_output: bool) -> io::Result<()> {
        let out = match self.action {
            Action::List => list(store, &self.worktree)?,
            Action::Inspect { path } => Bundle::load(&open_path(&path)?.1, false)?.info(),
            Action::Remove { name, expected } => {
                if !skill_name(&name) {
                    return Err(bad("Invalid skill name"));
                }
                change(store, &self.worktree, &name, Some(&expected), None)?
            }
            action => {
                let (path, hash, expected) = match action {
                    Action::Install { path, hash } => (path, hash, None),
                    Action::Update {
                        path,
                        hash,
                        expected,
                    } => (path, hash, Some(expected)),
                    _ => unreachable!(),
                };
                let bundle = Bundle::load(&open_path(&path)?.1, false)?;
                if hash != bundle.hash {
                    return Err(bad("Bundle does not match the inspected SHA-256"));
                }
                change(
                    store,
                    &self.worktree,
                    &bundle.name,
                    expected.as_deref(),
                    Some(&bundle),
                )?
            }
        };
        super::print(
            json_output,
            "skills",
            &out,
            [serde_json::to_string_pretty(&out)?],
        )
    }
}
