//! Branch picker for a single approved project. Read reference names beneath its pinned Git admin directory.
use super::{DENIED, Fault, Grants, INVALID, IO, Root, State, base};
use cap_std::fs::Dir;
use git2::{ObjectType, Oid, Reference, Repository};
use orca_transport::catalog::{SEARCH_CANONICAL_REFS, SEARCH_QUALIFIED_REFS};
use orca_workspace::{Store, repo_hooks::read_single_config};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};

const TOO_LARGE: Fault = (
    "repo_ref_search_limit",
    "This repository exceeds the bounded ref search",
);
const INVALID_LIMIT: Fault = (
    "invalid_limit",
    "Expected a positive safe integer ref search limit",
);

#[derive(Copy, Clone, PartialEq, Eq)]
pub(crate) enum SelectorForm {
    Canonical,
    Qualified,
    Legacy,
}
impl SelectorForm {
    pub(crate) fn from_capabilities(value: &Value) -> Self {
        let has = |name: &str| {
            value
                .as_array()
                .is_some_and(|items| items.iter().any(|v| v.as_str() == Some(name)))
        };
        if has(SEARCH_CANONICAL_REFS) {
            Self::Canonical
        } else if has(SEARCH_QUALIFIED_REFS) {
            Self::Qualified
        } else {
            Self::Legacy
        }
    }
}

struct Search<'a> {
    query: &'a str,
    limit: usize,
    capped: bool,
    remote: bool,
    form: SelectorForm,
}
impl Grants {
    pub fn has_ref_search_grant(&self) -> bool {
        !self.0.is_empty()
    }
    pub fn search_refs(
        &self,
        store: &Store,
        params: &Value,
        form: SelectorForm,
    ) -> Result<Value, Fault> {
        let grant = self.select(store, params)?;
        let query = params["query"]
            .as_str()
            .filter(|q| q.len() <= 4096)
            .ok_or(INVALID)?;
        // The parameter parser treats non-numeric optional values as absent. JS JSON
        // numbers such as 2.0 and 2e0 denote the same safe integer as 2.
        let n = match params["limit"].as_f64() {
            Some(n) if n.fract() == 0.0 && (1.0..=9_007_199_254_740_991.0).contains(&n) => n as u64,
            Some(_) => return Err(INVALID_LIMIT),
            None => 25,
        };
        let remote = match params.get("namespace") {
            None => false,
            Some(v) if v == "remote" => true,
            _ => return Err(INVALID),
        };
        let spec = Search {
            query,
            limit: n.min(1000) as usize,
            capped: n > 1000,
            remote,
            form,
        };
        let response = match (grant.active(store)?, &grant.root) {
            (State::Ready(Some(repo)), Root::Git(pin)) => search(&repo, &pin.admin_dir()?, spec)?,
            (State::Ready(None), Root::Folder(_)) => json!({"refs":[],"truncated":false}),
            _ => return Err(DENIED),
        };
        if matches!(grant.active(store)?, State::Stopped(_)) {
            return Err(DENIED);
        }
        // Allow room for the encrypted RPC envelope in the common 4 MiB text frame.
        if serde_json::to_vec(&response).map_err(|_| IO)?.len() > 4 * 1024 * 1024 - 4096 {
            return Err(TOO_LARGE);
        }
        Ok(response)
    }
}

enum Target {
    Oid(Oid),
    Sym(String),
}
struct Refs {
    entries: BTreeMap<String, Target>,
    visited: usize,
}
impl Refs {
    fn insert(&mut self, key: &str, value: &str, repo: &Repository) -> Result<(), Fault> {
        if key.len() > 1024 || !Reference::is_valid_name(key) {
            return Ok(());
        }
        if self.entries.len() >= 65_536 {
            return Err(TOO_LARGE);
        }
        if let Some(target) = value.strip_prefix("ref: ") {
            if target.starts_with("refs/") && Reference::is_valid_name(target) {
                self.entries
                    .insert(key.to_owned(), Target::Sym(target.to_owned()));
            }
        } else if let Ok(oid) = Oid::from_str_ext(value, repo.object_format())
            && oid.to_string().eq_ignore_ascii_case(value)
        {
            self.entries.insert(key.to_owned(), Target::Oid(oid));
        }
        Ok(())
    }
    fn load(admin: &Dir, repo: &Repository) -> Result<Self, Fault> {
        let mut refs = Self {
            entries: BTreeMap::new(),
            visited: 0,
        };
        if let Some(packed) =
            read_single_config(admin, "packed-refs", 4 * 1024 * 1024).map_err(|_| DENIED)?
        {
            for (oid, name) in packed.lines().filter_map(|s| s.split_once(' ')) {
                if name.starts_with("refs/") {
                    refs.insert(name, oid, repo)?;
                }
            }
        } else if !matches!(admin.symlink_metadata("packed-refs"), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        {
            // Ignoring an unsafe packed table could falsely abbreviate a colliding loose ref.
            return Err(DENIED);
        }
        if let Some(dir) = base::subdir(admin, "refs")? {
            refs.walk(&dir, "refs", repo, 0)?;
        }
        Ok(refs)
    }
    fn walk(
        &mut self,
        dir: &Dir,
        parent: &str,
        repo: &Repository,
        depth: usize,
    ) -> Result<(), Fault> {
        if depth > 32 {
            return Err(TOO_LARGE);
        }
        for entry in dir.entries().map_err(|_| IO)? {
            self.visited += 1;
            if self.visited > 65_536 {
                return Err(TOO_LARGE);
            }
            let entry = entry.map_err(|_| IO)?;
            let Ok(component) = entry.file_name().into_string() else {
                continue;
            };
            let name = format!("{parent}/{component}");
            if !Reference::is_valid_name(&name) {
                continue;
            }
            let kind = entry.file_type().map_err(|_| IO)?;
            if kind.is_dir() {
                let child = base::subdir(dir, &component)?.ok_or(DENIED)?;
                self.walk(&child, &name, repo, depth + 1)?;
            } else {
                if !kind.is_file() {
                    return Err(DENIED);
                }
                // A present loose ref masks its packed slot. Fail closed on hard links or reparses.
                self.entries.remove(&name);
                let value = read_single_config(dir, &component, 2048)
                    .map_err(|_| DENIED)?
                    .ok_or(DENIED)?;
                self.insert(&name, value.trim_end(), repo)?;
            }
        }
        Ok(())
    }
    fn oid(&self, name: &str) -> Option<Oid> {
        let mut next = name;
        for _ in 0..10 {
            match self.entries.get(next)? {
                Target::Oid(id) => return Some(*id),
                Target::Sym(key) => next = key,
            }
        }
        None
    }
    /// Git's first abbreviation candidate lives directly under GIT_DIR (e.g. ORIG_HEAD).
    /// An unreadable candidate keeps the selector qualified; its contents never leave the host.
    fn admin_ref_may_exist(&self, admin: &Dir, label: &str, format: git2::ObjectFormat) -> bool {
        let Ok(mut dir) = admin.try_clone() else {
            return true;
        };
        let mut parts = label.split('/').peekable();
        while let Some(part) = parts.next() {
            if parts.peek().is_some() {
                match base::subdir(&dir, part) {
                    Ok(Some(d)) => dir = d,
                    Ok(None) => return false,
                    Err(_) => return true,
                }
                continue;
            }
            match dir.symlink_metadata(part) {
                Ok(m) if m.is_dir() => return false,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return false,
                Err(_) => return true,
                Ok(_) => (),
            }
            let Ok(Some(text)) = read_single_config(&dir, part, 2048) else {
                return true;
            };
            let value = text.trim_end();
            return value
                .strip_prefix("ref: ")
                .is_some_and(|r| self.oid(r).is_some())
                || value.split_whitespace().next().is_some_and(|s| {
                    Oid::from_str_ext(s, format)
                        .is_ok_and(|oid| oid.to_string().eq_ignore_ascii_case(s))
                });
        }
        false
    }
    fn selector<'a>(
        &self,
        admin: &Dir,
        full: &'a str,
        label: &'a str,
        form: SelectorForm,
        format: git2::ObjectFormat,
    ) -> &'a str {
        if form == SelectorForm::Canonical {
            return full;
        }
        let full_needed = full.starts_with("refs/heads/") && label.contains('/')
            || label.starts_with("refs/")
            || label == "HEAD"
            || form == SelectorForm::Qualified && label.contains(['\'', '"'])
            || [
                format!("refs/{label}"),
                format!("refs/tags/{label}"),
                format!("refs/heads/{label}"),
                format!("refs/remotes/{label}"),
                format!("refs/remotes/{label}/HEAD"),
            ]
            .iter()
            .any(|key| key != full && self.entries.contains_key(key))
            || self.admin_ref_may_exist(admin, label, format);
        if full_needed { full } else { label }
    }
}

fn matches_query(label: &str, q: &str) -> bool {
    if label.contains(q) {
        return true;
    }
    let tokens: Vec<_> = q.split('/').filter(|s| !s.is_empty()).collect();
    let leading = q.starts_with('/');
    let trailing = q.ends_with('/');
    if tokens.is_empty() || tokens.len() == 1 && !leading && !trailing {
        return false;
    }
    let segments: Vec<_> = label.split('/').collect();
    if !leading && !trailing && segments.len() != tokens.len() {
        return false;
    }
    segments
        .windows(tokens.len())
        .enumerate()
        .any(|(start, part)| {
            (!leading || start > 0)
                && (!trailing || start + part.len() < segments.len())
                && part.iter().zip(&tokens).all(|(s, t)| s.contains(t))
        })
}

/// The legacy Git patterns search two ranked groups. A segmented name has exactly one
/// component per query token; a branch-root match starts with the literal joined query.
fn legacy_groups(label: &str, branch: Option<&str>, tokens: &[&str], joined: &str) -> [bool; 2] {
    if tokens.len() <= 1 {
        return [tokens.first().is_none_or(|t| label.contains(t)), false];
    }
    let mut parts = label.split('/');
    let segmented = tokens
        .iter()
        .all(|t| parts.next().is_some_and(|p| p.contains(t)))
        && parts.next().is_none();
    [segmented, branch.is_some_and(|b| b.starts_with(joined))]
}

fn search(repo: &Repository, admin: &Dir, spec: Search<'_>) -> Result<Value, Fault> {
    let refs = Refs::load(admin, repo)?;
    let remotes: BTreeSet<_> = base::remote_names(repo, admin)?
        .into_iter()
        .filter_map(|n| String::from_utf8(n).ok())
        .collect();
    let q = spec.query.trim().replace(['*', '?', '[', ']', '\\'], "");
    let folded = q.to_lowercase();
    let tokens: Vec<_> = q.split('/').filter(|s| !s.is_empty()).collect();
    let joined = tokens.join("/");
    let odb = repo.odb().map_err(|_| IO)?;
    let mut dates = HashMap::new();
    let mut total = 0usize;
    let mut rows = Vec::new();
    for full in refs.entries.keys() {
        let remote = full.strip_prefix("refs/remotes/");
        let Some(label) = remote.or_else(|| full.strip_prefix("refs/heads/")) else {
            continue;
        };
        if spec.remote && remote.is_none() {
            continue;
        }
        let configured_branch = remote.and_then(|r| {
            r.rmatch_indices('/')
                .find(|(i, _)| remotes.contains(&r[..*i]))
                .map(|(i, _)| &r[i + 1..])
        });
        let fallback_branch = remote.and_then(|r| r.split_once('/').map(|(_, b)| b));
        let branch = configured_branch.or(fallback_branch);
        if branch == Some("HEAD") {
            continue;
        }
        let groups = if spec.form == SelectorForm::Legacy {
            // With configured remotes, only those roots qualify for the branch-root group.
            let root = if remote.is_none() {
                Some(label)
            } else if remotes.is_empty() {
                fallback_branch
            } else {
                configured_branch
            };
            legacy_groups(label, root, &tokens, &joined)
        } else {
            [matches_query(&label.to_lowercase(), &folded), false]
        };
        if !groups.contains(&true) {
            continue;
        }
        let selector = refs.selector(admin, full, label, spec.form, repo.object_format());
        let Some(oid) = refs.oid(full) else {
            continue;
        };
        let when = match dates.get(&oid) {
            Some(t) => *t,
            None => {
                if dates.len() >= 16_384 {
                    return Err(TOO_LARGE);
                }
                let (size, kind) = odb.read_header(oid).map_err(|_| IO)?;
                let time = if kind == ObjectType::Commit {
                    total = total.saturating_add(size);
                    if size > 1024 * 1024 || total > 64 * 1024 * 1024 {
                        return Err(TOO_LARGE);
                    }
                    repo.find_commit(oid).map_err(|_| IO)?.time().seconds()
                } else {
                    0
                };
                dates.insert(oid, time);
                time
            }
        };
        rows.push((
            std::cmp::Reverse(when),
            full.as_str(),
            selector,
            branch.unwrap_or(label),
            groups,
        ));
    }
    rows.sort_unstable();
    let mut groups = [Vec::new(), Vec::new()];
    let scan = spec.limit + 1;
    let max_candidates = scan * 4;
    let mut counts = [0usize; 2];
    for (_, _, name, local, matched) in rows {
        for (i, group) in groups.iter_mut().enumerate() {
            if !matched[i] {
                continue;
            }
            counts[i] += 1;
            if group.len() >= scan
                || spec.form == SelectorForm::Legacy
                    && (counts[i] > max_candidates || !spec.remote && name.starts_with("refs/"))
            {
                continue;
            }
            group.push((name, local));
        }
    }
    let mut page = Vec::new();
    let mut seen = BTreeSet::new();
    for index in 0..scan {
        for group in &groups {
            if let Some(&(name, local)) = group.get(index)
                && seen.insert(name)
            {
                page.push((name, local));
            }
        }
        if page.len() >= scan {
            break;
        }
    }
    let truncated = page.len() > spec.limit
        || (!spec.remote && spec.capped)
        || (spec.form == SelectorForm::Legacy
            && spec.remote
            && counts.iter().any(|n| *n >= max_candidates));
    let mut names = Vec::new();
    let mut details = Vec::new();
    for (name, local) in page.into_iter().take(spec.limit) {
        if spec.form == SelectorForm::Legacy && name.starts_with("refs/") {
            continue;
        }
        names.push(name);
        details.push(json!({"refName":name,"localBranchName":local}));
    }
    let mut result = json!({"refs":names,"refDetails":details,"truncated":truncated});
    if spec.remote {
        result["namespace"] = "remote".into();
    }
    Ok(result)
}
