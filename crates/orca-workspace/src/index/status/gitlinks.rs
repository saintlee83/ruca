//! Parent porcelain rows for explicitly selected, initialized gitlinks.
use super::{MAX_ROWS, head_id, lines};
use crate::{index::local_files, invalid};
use cap_std::fs::Dir;
use git2::{ErrorCode, ObjectType, Oid, Repository, Status, StatusOptions};
use serde_json::{Value, json};
use std::{collections::BTreeMap, io, path::Path};

pub type Pointers = (Option<Oid>, Option<Oid>);
pub fn pointers(repo: &Repository, path: &Path) -> io::Result<Pointers> {
    let index = repo.index().map_err(io::Error::other)?;
    let cached = index
        .get_path(path, 0)
        .filter(|e| e.mode == 0o160000)
        .map(|e| e.id);
    let head = head_id(repo)
        .map_err(io::Error::other)?
        .map(|id| repo.find_commit(id).and_then(|c| c.tree()))
        .transpose()
        .map_err(io::Error::other)?;
    let committed = match head.as_ref().map(|t| t.get_path(path)) {
        Some(Ok(e)) if e.kind() == Some(ObjectType::Commit) => Some(e.id()),
        Some(Err(e)) if e.code() != ErrorCode::NotFound => return Err(io::Error::other(e)),
        _ => None,
    };
    if committed.is_none()
        && cached.is_none()
        && !(1..=3).any(|s| index.get_path(path, s).is_some_and(|e| e.mode == 0o160000))
    {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "Choose a tracked Git link",
        ));
    }
    Ok((committed, cached))
}

// .gitmodules is data. Resolve only literal path/ignore entries; never resolve include paths or URLs.
#[derive(Default)]
pub struct Rules(BTreeMap<String, (String, Option<String>)>);
impl Rules {
    pub fn read(root: &Dir, repo: &Repository) -> io::Result<Self> {
        const LIMIT: usize = 256 * 1024;
        let contents = match lines::working(root, ".gitmodules", LIMIT, &|_| true) {
            lines::Input::Bytes(v) => v,
            lines::Input::Missing => {
                let Some(e) = repo
                    .index()
                    .map_err(io::Error::other)?
                    .get_path(Path::new(".gitmodules"), 0)
                else {
                    return Ok(Self::default());
                };
                let (len, kind) = repo
                    .odb()
                    .and_then(|o| o.read_header(e.id))
                    .map_err(io::Error::other)?;
                if len > LIMIT || kind != ObjectType::Blob || e.mode != 0o100644 {
                    return Err(invalid("Unsupported .gitmodules index entry"));
                }
                repo.find_blob(e.id)
                    .map_err(io::Error::other)?
                    .content()
                    .into()
            }
            _ => return Err(invalid("Cannot inspect .gitmodules safely")),
        };
        let raw = std::str::from_utf8(&contents).map_err(io::Error::other)?;
        let mut sections: BTreeMap<String, (Option<String>, Option<String>)> = BTreeMap::new();
        let mut active = None;
        let mut logical = String::new();
        for line in raw.trim_start_matches('\u{feff}').lines() {
            logical.push_str(line);
            if logical.bytes().rev().take_while(|c| *c == b'\\').count() % 2 == 1 {
                logical.pop();
                continue;
            }
            let line = std::mem::take(&mut logical);
            let line = line.trim();
            if line.is_empty() || line.starts_with([';', '#']) {
                continue;
            }
            if let Some(header) = line.strip_prefix('[') {
                let end = header
                    .rfind(']')
                    .ok_or_else(|| invalid("Invalid .gitmodules section"))?;
                let header = header[..end].trim();
                active = if let Some((kind, name)) = header.split_once(char::is_whitespace)
                    && kind.eq_ignore_ascii_case("submodule")
                {
                    Some(value(name.trim())?)
                } else if let Some((kind, name)) = header.split_once('.')
                    && kind.eq_ignore_ascii_case("submodule")
                {
                    Some(name.to_ascii_lowercase())
                } else {
                    None
                };
            } else if let Some(name) = &active
                && let Some((key, v)) = line.split_once('=')
            {
                let slot = sections.entry(name.clone()).or_default();
                match key.trim().to_ascii_lowercase().as_str() {
                    "path" => slot.0 = Some(value(v.trim())?),
                    "ignore" => slot.1 = Some(value(v.trim())?),
                    _ => (),
                }
            }
        }
        if !logical.is_empty() {
            return Err(invalid("Incomplete .gitmodules line"));
        }
        let mut rules = Self::default();
        for (name, (path, ignore)) in sections {
            if let Some(path) = path
                && rules.0.insert(path, (name, ignore)).is_some()
            {
                return Err(invalid("Ambiguous submodule path"));
            }
        }
        Ok(rules)
    }
    fn ignore(&self, parent: &Repository, path: &str) -> io::Result<Ignore> {
        let rule = self.0.get(path);
        let name = rule.map(|(n, _)| n.as_str()).unwrap_or(path);
        let cfg = parent.config().map_err(io::Error::other)?;
        let get = |key: &str| match cfg.get_string(key) {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.code() == ErrorCode::NotFound => Ok(None),
            Err(e) => Err(io::Error::other(e)),
        };
        let setting = get(&format!("submodule.{name}.ignore"))?
            .or_else(|| rule.and_then(|(_, v)| v.clone()))
            .or(get("diff.ignoreSubmodules")?);
        match setting
            .as_deref()
            .unwrap_or("none")
            .to_ascii_lowercase()
            .as_str()
        {
            "none" => Ok(Ignore::None),
            "untracked" => Ok(Ignore::Untracked),
            "dirty" => Ok(Ignore::Dirty),
            "all" => Ok(Ignore::All),
            _ => Err(invalid("Invalid submodule ignore setting")),
        }
    }
}
fn value(source: &str) -> io::Result<String> {
    let mut out = String::new();
    let mut quoted = false;
    let mut keep = 0;
    let mut chars = source.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                continue;
            }
            ';' | '#' if !quoted => break,
            '\\' => {
                let c = match chars.next() {
                    Some('n') => '\n',
                    Some('t') => '\t',
                    Some('b') => '\u{8}',
                    Some(c @ ('\\' | '"')) => c,
                    _ => return Err(invalid("Invalid .gitmodules escape")),
                };
                out.push(c);
            }
            c => out.push(c),
        }
        if quoted || !c.is_whitespace() {
            keep = out.len();
        }
    }
    if quoted {
        return Err(invalid("Unclosed .gitmodules quote"));
    }
    out.truncate(keep);
    Ok(out)
}

#[derive(PartialEq)]
enum Ignore {
    None,
    Untracked,
    Dirty,
    All,
}
#[derive(Default)]
struct Move {
    sources: Vec<String>,
    destinations: Vec<String>,
}
struct MeasuredPointer {
    before: Option<Oid>,
    after: Option<Oid>,
    ignored: bool,
}

pub struct Baseline<'r> {
    base: String,
    tree: Option<git2::Tree<'r>>,
    complete: bool,
    moves: BTreeMap<Oid, Move>,
    pointers: BTreeMap<String, MeasuredPointer>,
}
impl<'r> Baseline<'r> {
    pub fn from_view(parent: &'r Repository, view: &Value) -> Option<Self> {
        let base = view["branchLineTotal"]["mergeBase"].as_str()?;
        let tree = lines::base_tree(parent, base).ok();
        let moves = tree
            .as_ref()
            .and_then(|tree| Self::possible_moves(parent, tree));
        Some(Self {
            base: base.into(),
            complete: moves.is_some(),
            tree,
            moves: moves.unwrap_or_default(),
            pointers: BTreeMap::new(),
        })
    }
    fn possible_moves(parent: &Repository, tree: &git2::Tree<'_>) -> Option<BTreeMap<Oid, Move>> {
        let d = parent.diff_tree_to_index(Some(tree), None, None).ok()?;
        if d.deltas().len() > MAX_ROWS {
            return None;
        }
        let mut moves: BTreeMap<Oid, Move> = BTreeMap::new();
        for entry in d.deltas() {
            let a = entry.old_file();
            let b = entry.new_file();
            if a.mode() == git2::FileMode::Commit && b.id().is_zero() {
                moves
                    .entry(a.id())
                    .or_default()
                    .sources
                    .push(a.path()?.to_str()?.to_owned());
            }
            if b.mode() == git2::FileMode::Commit && a.id().is_zero() {
                moves
                    .entry(b.id())
                    .or_default()
                    .destinations
                    .push(b.path()?.to_str()?.to_owned());
            }
        }
        moves.retain(|_, p| !p.sources.is_empty() && !p.destinations.is_empty());
        Some(moves)
    }
    fn record(&mut self, name: &str, cached: Option<Oid>, tip: Option<Oid>, ignore: &Ignore) {
        let Some(tree) = &self.tree else {
            self.complete = false;
            return;
        };
        let before = match lines::tree_file(Some(tree), name) {
            Ok(Some((id, 0o160000))) => Some(id),
            Ok(None) => None,
            _ => {
                self.complete = false;
                return;
            }
        };
        if cached.is_some() && tip.is_none() {
            self.complete = false;
            return;
        }
        self.pointers.insert(
            name.into(),
            MeasuredPointer {
                before,
                after: cached.and(tip),
                ignored: *ignore == Ignore::All,
            },
        );
    }
    fn counts(mut self) -> Option<lines::Total> {
        if !self.complete {
            return None;
        }
        for (id, pair) in self.moves {
            let mut same = Vec::new();
            for name in &pair.destinations {
                let entry = self.pointers.get(name)?;
                if !entry.ignored && entry.after == Some(id) {
                    same.push(name);
                }
            }
            if same.is_empty() {
                continue;
            }
            // Git -M first pairs equal staged IDs. A changed final checkout breaks the
            // pairing. A single still-identical and authorized pair contributes 0/0.
            let mut source = Vec::new();
            for name in &pair.sources {
                if !self.pointers.get(name)?.ignored {
                    source.push(name);
                }
            }
            if source.is_empty() {
                continue;
            }
            if source.len() != 1 || same.len() != 1 {
                return None;
            }
            self.pointers.remove(source[0]);
            self.pointers.remove(same[0]);
        }
        let mut sum = lines::Total::default();
        for (name, data) in self.pointers {
            if !data.ignored && data.before != data.after {
                sum.pointer(&name, data.before.is_some(), data.after.is_some());
            }
        }
        Some(sum)
    }
    fn apply(self, report: &mut Value) {
        let base = self.base.clone();
        if let Some(sum) = self.counts() {
            sum.merge(&mut report["branchLineTotal"]);
        } else {
            report.as_object_mut().unwrap().remove("branchLineTotal");
            report["branchLineTotalUnavailable"] = base.into();
        }
    }
}
pub struct Measurement<'a, 'r> {
    pub counts: bool,
    pub baseline: &'a mut Option<Baseline<'r>>,
}
pub fn entries(
    parent: &Repository,
    name: &str,
    module: &Repository,
    rules: &Rules,
    links: Pointers,
    visible: impl Fn(&str) -> bool,
    measurement: Measurement<'_, '_>,
) -> io::Result<Vec<Value>> {
    let Measurement { counts, baseline } = measurement;
    if let Some(row) = super::conflict_entry(parent, name).map_err(io::Error::other)? {
        if let Some(b) = baseline {
            b.complete = false;
        }
        return Ok(vec![row]);
    }
    let (before, cached) = links;
    let ignore = rules.ignore(parent, name)?;
    let now = head_id(module).map_err(io::Error::other)?;
    if let Some(b) = baseline {
        b.record(name, cached, now, &ignore);
    }
    let moved = cached.is_some() && now != cached && ignore != Ignore::All;
    let mut tracked = false;
    let mut untracked = false;
    if cached.is_some() && matches!(ignore, Ignore::None | Ignore::Untracked) {
        let mut opts = StatusOptions::new();
        opts.include_untracked(ignore == Ignore::None)
            .recurse_untracked_dirs(true)
            .include_ignored(false)
            .exclude_submodules(true)
            .update_index(false);
        let changes = module.statuses(Some(&mut opts)).map_err(io::Error::other)?;
        for (i, e) in changes.iter().enumerate() {
            if i >= 10000 {
                return Err(invalid("Submodule status exceeds limit"));
            }
            if !visible(e.path().map_err(io::Error::other)?) {
                continue;
            }
            let flags = e.status();
            tracked |= !(flags & !(Status::WT_NEW | Status::IGNORED)).is_empty();
            untracked |= flags.is_wt_new();
            if tracked && (ignore == Ignore::Untracked || untracked) {
                break;
            }
        }
    }
    let mut out = Vec::new();
    let mut add = |area: &str, status: &str, stat: Option<(u64, u64)>| {
        let changed = moved || (!tracked && !untracked && status == "modified");
        let mut row = json!({"path":name,"area":area,"status":status,"submodule":{"commitChanged":changed,"trackedChanges":tracked,"untrackedChanges":untracked}});
        if counts && let Some((a, r)) = stat {
            row["added"] = a.into();
            row["removed"] = r.into();
        }
        out.push(row);
    };
    if before != cached {
        let kind = if before.is_none() {
            "added"
        } else if cached.is_none() {
            "deleted"
        } else {
            "modified"
        };
        add(
            "staged",
            kind,
            (ignore != Ignore::All)
                .then_some((u64::from(cached.is_some()), u64::from(before.is_some()))),
        );
    }
    if moved || tracked || untracked {
        add(
            "unstaged",
            "modified",
            if moved {
                Some((1, 1))
            } else if tracked {
                Some((0, 0))
            } else {
                None
            },
        );
    }
    if cached.is_none()
        && !parent
            .status_should_ignore(Path::new(name))
            .map_err(io::Error::other)?
    {
        out.push(json!({"path":format!("{name}/"),"area":"untracked","status":"untracked"}));
    }
    Ok(out)
}
pub fn append(
    parent: &Repository,
    report: &mut Value,
    mut additions: Vec<Value>,
    baseline: Option<Baseline<'_>>,
) -> io::Result<()> {
    if let Some(b) = baseline {
        b.apply(report);
    }
    if additions.is_empty() {
        return Ok(());
    }
    let recurse = parent
        .config()
        .and_then(|c| c.get_bool("submodule.recurse"))
        .unwrap_or(false);
    if recurse
        && additions
            .iter()
            .any(|r| r["submodule"].is_object() && r["status"] != "deleted")
    {
        for r in &mut additions {
            if r["submodule"].is_object() {
                r["submodule"]["restoreRecurses"] = true.into();
            }
        }
    }
    let ignored = report["ignoredPaths"].as_array().map_or(0, Vec::len);
    let earlier = report["didHitLimit"] == true;
    let list = report["entries"]
        .as_array_mut()
        .ok_or_else(|| invalid("Invalid parent status"))?;
    list.append(&mut additions);
    list.sort_by(|a, b| {
        a["path"]
            .as_str()
            .cmp(&b["path"].as_str())
            .then_with(|| a["area"].as_str().cmp(&b["area"].as_str()))
    });
    let hit = earlier || list.len() + ignored > MAX_ROWS;
    list.truncate(MAX_ROWS.saturating_sub(ignored));
    let count = list.len() + usize::from(hit);
    report["statusLength"] = count.into();
    report["didHitLimit"] = hit.into();
    if hit {
        let object = report.as_object_mut().unwrap();
        object.remove("branchLineTotal");
        object.remove("branchLineTotalUnavailable");
        for r in object["entries"].as_array_mut().unwrap() {
            r.as_object_mut().unwrap().remove("added");
            r.as_object_mut().unwrap().remove("removed");
        }
    }
    Ok(())
}

pub fn select_dir(root: &Dir, rel: &Path, allowed: impl Fn(&Dir) -> bool) -> io::Result<Dir> {
    let mut dir = root.try_clone()?;
    let parts = local_files::components(rel)?;
    for (i, part) in parts.iter().enumerate() {
        dir = local_files::real_dir(&dir, part)?;
        if !allowed(&dir) || (i + 1 < parts.len() && local_files::child_root(&dir)?) {
            return Err(invalid(
                "Submodule crosses a protected directory or intermediate repository",
            ));
        }
    }
    Ok(dir)
}

type Identity = [(u64, u64); 3];
pub(super) fn owner_child(
    parent: &Repository,
    root: &Dir,
    rel: &Path,
    allowed: &dyn Fn(&Dir) -> bool,
) -> io::Result<(Repository, Dir, Identity)> {
    let dir = select_dir(root, rel, allowed)?;
    let work = parent
        .workdir()
        .ok_or_else(|| invalid("Select a parent Git worktree"))?
        .join(rel);
    let marker = work.join(".git");
    let meta = dir.symlink_metadata(".git")?;
    if local_files::link(&meta) || !(meta.is_file() || meta.is_dir()) {
        return Err(invalid("Unsupported submodule metadata"));
    }
    let admin = if meta.is_file() {
        if meta.len() > 8192 {
            return Err(invalid("Oversized Git pointer"));
        }
        let file = local_files::small_file(&dir, ".git", meta.len())?;
        let target = std::str::from_utf8(&file)
            .map_err(io::Error::other)?
            .trim_end()
            .strip_prefix("gitdir: ")
            .ok_or_else(|| invalid("Invalid Git pointer"))?;
        crate::canonical_path(&work.join(target))?
    } else {
        crate::canonical_path(&marker)?
    };
    if admin != marker
        && ![parent.path(), parent.commondir()]
            .iter()
            .any(|p| crate::canonical_path(p).is_ok_and(|p| admin.starts_with(p.join("modules"))))
    {
        return Err(invalid(
            "Submodule metadata lies outside the selected parent",
        ));
    }
    let ad = Dir::open_ambient_dir(&admin, cap_std::ambient_authority())?;
    for path in [
        "HEAD",
        "index",
        "config",
        "config.worktree",
        "commondir",
        "gitdir",
        "refs",
        "packed-refs",
    ] {
        match ad.symlink_metadata(path) {
            Ok(m) if local_files::link(&m) => return Err(invalid("Redirected submodule metadata")),
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => (),
        }
    }
    let objects = local_files::real_dir(&ad, "objects")?;
    match objects.symlink_metadata("info/alternates") {
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        _ => return Err(invalid("Alternate submodule object store")),
    }
    let pack = match local_files::real_dir(&objects, "pack") {
        Ok(d) => Some(d),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    for directory in std::iter::once(&objects).chain(pack.as_ref()) {
        for (i, entry) in directory.entries()?.enumerate() {
            if i >= 8192 || local_files::link(&directory.symlink_metadata(entry?.file_name())?) {
                return Err(invalid("Unsupported submodule object directory"));
            }
        }
    }
    let child = Repository::open_ext(
        &work,
        git2::RepositoryOpenFlags::NO_SEARCH,
        std::iter::empty::<&Path>(),
    )
    .map_err(io::Error::other)?;
    if crate::canonical_path(child.path())? != admin
        || crate::canonical_path(child.commondir())? != admin
        || child
            .workdir()
            .map(crate::canonical_path)
            .transpose()?
            .as_ref()
            != Some(&crate::canonical_path(&work)?)
    {
        return Err(invalid("Redirected submodule worktree or repository"));
    }
    let ids = [
        local_files::id(&dir)?,
        local_files::id(&ad)?,
        local_files::id(&objects)?,
    ];
    Ok((child, dir, ids))
}
