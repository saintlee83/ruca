use super::{DENIED, Dir, Fault, Handle, Path, PathBuf, Scope, Value, json};
use crate::files::{self, dir_id, private_stage, single_regular};
use cap_fs_ext::DirExt;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use std::{
    collections::VecDeque,
    io::{self, Read},
    sync::Arc,
    time::{Duration, Instant},
};
const LIMIT: usize = 100;
const DEPTH: usize = 3;
const BUDGET: usize = 20_000;
const TIME: Duration = Duration::from_secs(15);
pub(super) struct Entry {
    pub relative: PathBuf,
    dir: Handle,
    marker: Option<Handle>,
    pointer: bool,
}
pub(super) struct Scan {
    pub repos: Vec<Entry>,
    git: bool,
    truncated: bool,
    timed: bool,
    millis: u64,
}
pub(super) fn open_dir(d: &Dir, name: &str) -> Result<Dir, Fault> {
    let v = d.open_dir_nofollow(name).map_err(|_| DENIED)?;
    #[cfg(windows)]
    files::create::reject_reparse(&v)?;
    Ok(v)
}
pub(super) fn safe(d: &Dir, private: &[Handle]) -> Result<(), Fault> {
    if private.contains(&dir_id(d)?) || private_stage(d)? {
        return Err(DENIED);
    }
    Ok(())
}
fn walk(scope: &Scope, private: &[Handle], p: &Path) -> Result<Dir, Fault> {
    let mut d = scope.root.checked_root()?;
    safe(&d, private)?;
    for part in p.components() {
        let std::path::Component::Normal(part) = part else {
            return Err(DENIED);
        };
        let n = part
            .to_str()
            .filter(|s| files::valid_edit_name(s))
            .ok_or(DENIED)?;
        if files::git_admin(&d)? {
            return Err(DENIED);
        }
        d = open_dir(&d, n)?;
        safe(&d, private)?;
    }
    Ok(d)
}
pub(super) fn small(d: &Dir, n: &str, max: usize) -> Result<(String, Handle), Fault> {
    let f = single_regular(d, n, false)?;
    let id = files::read_baseline::pin(d, n, &f)?;
    let f = f.into_std();
    let version = files::stat::version(&f)?;
    let mut bytes = Vec::new();
    (&f).take(max as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| DENIED)?;
    if bytes.len() > max || files::stat::version(&f)? != version {
        return Err(DENIED);
    }
    let current = single_regular(d, n, false)?;
    if files::read_baseline::pin(d, n, &current)? != id {
        return Err(DENIED);
    }
    Ok((String::from_utf8(bytes).map_err(|_| DENIED)?, id))
}
fn layout(admin: &Dir, private: &[Handle]) -> Result<(), Fault> {
    // A primary checkout cannot redirect to another common Git store.
    match admin.symlink_metadata("commondir") {
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        _ => return Err(DENIED),
    }
    let (head, _) = small(admin, "HEAD", 1024)?;
    let head = head.trim_end();
    if !(head
        .strip_prefix("ref: ")
        .is_some_and(|r| r.starts_with("refs/") && git2::Reference::is_valid_name(r))
        || matches!(head.len(), 40 | 64) && head.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(DENIED);
    }
    safe(&open_dir(admin, "objects")?, private)?;
    safe(&open_dir(admin, "refs")?, private)?;
    Ok(())
}
pub(super) fn primary_marker(dir: &Dir, private: &[Handle]) -> Result<Handle, Fault> {
    let admin = open_dir(dir, ".git")?;
    safe(&admin, private)?;
    layout(&admin, private)?;
    files::pin_directory(&admin)
}
fn clean(root: &Path, base: &Path, raw: &str) -> Option<PathBuf> {
    let raw = Path::new(raw);
    let mut rel = if raw.is_absolute() {
        PathBuf::new()
    } else {
        base.to_owned()
    };
    let parts = if raw.is_absolute() {
        raw.strip_prefix(root).ok()?
    } else {
        raw
    };
    for c in parts.components() {
        match c {
            std::path::Component::Normal(n) => rel.push(n),
            std::path::Component::CurDir => (),
            std::path::Component::ParentDir if rel.pop() => (),
            _ => return None,
        }
    }
    Some(rel)
}
fn linked(
    scan: &Scan,
    scope: &Scope,
    private: &[Handle],
    rel: &Path,
    dir: &Dir,
) -> Result<(Handle, PathBuf), Fault> {
    let (marker, id) = small(dir, ".git", 4096)?;
    let desired = clean(
        &scope.path,
        rel,
        marker.trim().strip_prefix("gitdir: ").ok_or(DENIED)?,
    )
    .ok_or(DENIED)?;
    let branch = desired
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| files::valid_edit_name(s))
        .ok_or(DENIED)?;
    let worktrees = desired
        .parent()
        .filter(|p| p.ends_with("worktrees"))
        .ok_or(DENIED)?;
    let admin = worktrees
        .parent()
        .filter(|p| p.ends_with(".git"))
        .ok_or(DENIED)?;
    let primary = admin.parent().ok_or(DENIED)?;
    // A visible checkout cannot use a gitdir pointer to cross an ignored subtree or another checkout.
    let candidate = scan
        .repos
        .iter()
        .find(|r| r.relative == primary && !r.pointer && r.marker.is_some())
        .ok_or(DENIED)?;
    let owner = walk(scope, private, primary)?;
    if dir_id(&owner)? != candidate.dir {
        return Err(DENIED);
    }
    let metadata = open_dir(&owner, ".git")?;
    safe(&metadata, private)?;
    if candidate.marker.as_ref() != Some(&dir_id(&metadata)?) {
        return Err(DENIED);
    }
    layout(&metadata, private)?;
    let worktrees = open_dir(&metadata, "worktrees")?;
    safe(&worktrees, private)?;
    let entry = open_dir(&worktrees, branch)?;
    safe(&entry, private)?;
    let (back, _) = small(&entry, "gitdir", 4096)?;
    let (common, _) = small(&entry, "commondir", 4096)?;
    if clean(&scope.path, &desired, back.trim()).as_deref() != Some(rel.join(".git").as_path())
        || clean(&scope.path, &desired, common.trim()).as_deref() != Some(admin)
    {
        return Err(DENIED);
    }
    Ok((id, primary.to_owned()))
}
fn discover(private: &[Handle], rel: &Path, d: &Dir) -> Result<Option<Entry>, Fault> {
    let meta = match d.symlink_metadata(".git") {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            // Bare marker names may appear in discovery, without traversing administrative data.
            if d.symlink_metadata("HEAD").is_ok_and(|m| m.is_file())
                && d.symlink_metadata("objects").is_ok_and(|m| m.is_dir())
                && d.symlink_metadata("refs").is_ok_and(|m| m.is_dir())
            {
                return Ok(Some(Entry {
                    relative: rel.to_owned(),
                    dir: files::pin_directory(d)?,
                    marker: None,
                    pointer: false,
                }));
            }
            return Ok(None);
        }
        Err(_) => return Err(DENIED),
    };
    if !(meta.is_dir() || meta.is_file()) {
        return Err(DENIED);
    }
    let mut r = Entry {
        relative: rel.to_owned(),
        dir: files::pin_directory(d)?,
        marker: None,
        pointer: meta.is_file(),
    };
    if meta.is_dir() {
        let admin = open_dir(d, ".git")?;
        safe(&admin, private)?;
        r.marker = Some(files::pin_directory(&admin)?);
    } else {
        let file = single_regular(d, ".git", false)?;
        r.marker = Some(files::read_baseline::pin(d, ".git", &file)?);
    }
    Ok(Some(r))
}
fn skip(name: &str, depth: usize) -> bool {
    super::private_name(name)
        || !files::valid_edit_name(name)
        || depth > 0 && name.starts_with('.')
        || matches!(
            name,
            "node_modules"
                | ".next"
                | "dist"
                | "build"
                | ".cache"
                | "vendor"
                | "__pycache__"
                | ".turbo"
                | ".parcel-cache"
                | ".git"
                | ".svn"
                | ".hg"
                | ".jj"
                | ".sl"
                | ".repo"
                | "CVS"
        )
}
fn ignores(dir: &Dir, path: &Path) -> Result<Option<Gitignore>, Fault> {
    match dir.symlink_metadata(".gitignore") {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(DENIED),
        Ok(_) => (),
    }
    let (rules, _) = small(dir, ".gitignore", 64 * 1024)?;
    let mut b = GitignoreBuilder::new(path);
    for (i, line) in rules.lines().enumerate() {
        if i >= 1024 || line.len() > 1024 {
            return Err(DENIED);
        }
        b.add_line(None, line).map_err(|_| DENIED)?;
    }
    b.build().map(Some).map_err(|_| DENIED)
}
impl Scan {
    pub fn wire(&self, path: &Path) -> Value {
        let repos=self.repos.iter().map(|r|json!({"path":path.join(&r.relative),"displayName":r.relative.file_name().and_then(|s|s.to_str()),"depth":r.relative.components().count()})).collect::<Vec<_>>();
        json!({"selectedPath":path,"selectedPathKind":if self.git{"git_repo"}else{"non_git_folder"},"repos":repos,"truncated":self.truncated,"timedOut":self.timed,"stopped":false,"durationMs":self.millis,"maxDepth":DEPTH,"maxRepos":LIMIT,"timeoutMs":TIME.as_millis() as u64})
    }
    pub fn validate(&self, scope: &Scope, private: &[Handle], r: &Entry) -> Result<PathBuf, Fault> {
        let dir = walk(scope, private, &r.relative)?;
        if dir_id(&dir)? != r.dir {
            return Err(DENIED);
        }
        if r.pointer {
            let (id, path) = linked(self, scope, private, &r.relative, &dir)?;
            if r.marker.as_ref() != Some(&id) {
                return Err(DENIED);
            }
            return Ok(scope.path.join(path));
        }
        let admin = open_dir(&dir, ".git")?;
        safe(&admin, private)?;
        if r.marker.as_ref() != Some(&dir_id(&admin)?) {
            return Err(DENIED);
        }
        layout(&admin, private)?;
        Ok(scope.path.join(&r.relative))
    }
    pub fn read(scope: &Scope, private: &[Handle]) -> Result<Self, Fault> {
        let start = Instant::now();
        let root = scope.root.checked_root()?;
        safe(&root, private)?;
        let mut result = Self {
            repos: vec![],
            git: discover(private, Path::new(""), &root)?.is_some(),
            timed: false,
            truncated: false,
            millis: 0,
        };
        let mut queue = VecDeque::new();
        if !result.git {
            queue.push_back((
                PathBuf::new(),
                files::pin_directory(&root)?,
                Vec::<Arc<Gitignore>>::new(),
            ))
        }
        let mut count = 0;
        'scan: while let Some((rel, pin, mut rules)) = queue.pop_front() {
            if result.repos.len() == LIMIT {
                result.truncated = true;
                break;
            }
            if start.elapsed() >= TIME {
                result.timed = true;
                break;
            }
            let Ok(d) = walk(scope, private, &rel) else {
                continue;
            };
            if dir_id(&d)? != pin {
                continue;
            }
            let path = scope.path.join(&rel);
            match ignores(&d, &path) {
                Ok(Some(r)) => rules.push(Arc::new(r)),
                Err(_) => continue,
                _ => (),
            }
            let depth = rel.components().count();
            let mut names = Vec::new();
            let mut exhausted = false;
            for item in d.entries().map_err(|_| DENIED)? {
                count += 1;
                if count > BUDGET {
                    result.truncated = true;
                    exhausted = true;
                    break;
                }
                if start.elapsed() >= TIME {
                    result.timed = true;
                    break 'scan;
                }
                let Ok(e) = item else { continue };
                if !e.file_type().is_ok_and(|t| t.is_dir()) {
                    continue;
                }
                let Ok(name) = e.file_name().into_string() else {
                    continue;
                };
                if !skip(&name, depth) {
                    names.push(name)
                }
            }
            names.sort();
            for name in names {
                if result.repos.len() == LIMIT {
                    result.truncated = true;
                    break 'scan;
                }
                if start.elapsed() >= TIME {
                    result.timed = true;
                    break 'scan;
                }
                let child = rel.join(&name);
                let absolute = scope.path.join(&child);
                if absolute.as_os_str().len() > 4096 {
                    continue;
                }
                if rules
                    .iter()
                    .rev()
                    .find_map(|rule| {
                        let m = rule.matched(&absolute, true);
                        (!m.is_none()).then(|| m.is_ignore())
                    })
                    .unwrap_or(false)
                {
                    continue;
                }
                let Ok(d) = open_dir(&d, &name) else { continue };
                if safe(&d, private).is_err() {
                    continue;
                }
                match discover(private, &child, &d) {
                    Ok(Some(r)) => {
                        result.repos.push(r);
                    }
                    Ok(None) if depth < DEPTH && !files::git_admin(&d)? => {
                        if queue.len() >= 512 {
                            result.truncated = true;
                            continue;
                        }
                        queue.push_back((child, files::pin_directory(&d)?, rules.clone()));
                    }
                    _ => (),
                }
            }
            if exhausted {
                break;
            }
        }
        scope.root.checked_root()?;
        result.repos.retain(|r| {
            walk(scope, private, &r.relative)
                .and_then(|d| dir_id(&d))
                .is_ok_and(|id| id == r.dir)
        });
        result.millis = start.elapsed().as_millis() as u64;
        Ok(result)
    }
}
