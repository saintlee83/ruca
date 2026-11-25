//! Collect local evidence using the already pinned Git repository and file capabilities.
use super::*;
use ruca_workspace::index::{local_files::at_risk_entries, status::rows};
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) fn millis(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}
pub(super) struct Evidence {
    pub data: Value,
    pub clean: Option<bool>,
    pub reasons: Vec<&'static str>,
    pub blockers: Vec<&'static str>,
}
impl Evidence {
    pub fn absent() -> Self {
        Self {
            data: json!({"clean":null,"upstreamAhead":null,"upstreamBehind":null,"checkedAt":null}),
            clean: None,
            reasons: Vec::new(),
            blockers: Vec::new(),
        }
    }
}
fn base(repo: &Repository, store: &Store, p: &Project) -> Option<git2::Oid> {
    let configured = store.repo_settings(&p.path).ok()?.base_ref;
    let exact = |name: &str| {
        repo.find_reference(name)
            .ok()?
            .peel_to_commit()
            .ok()
            .map(|c| c.id())
    };
    if let Some(name) = configured {
        if name.starts_with("refs/") {
            return exact(&name);
        }
        return exact(&format!("refs/heads/{name}"))
            .or_else(|| exact(&format!("refs/remotes/{name}")));
    }
    exact("refs/remotes/origin/HEAD")
        .or_else(|| exact("refs/heads/main"))
        .or_else(|| exact("refs/heads/master"))
}
fn reflog_stamp(line: &[u8]) -> Option<u64> {
    let prefix = line.split(|b| *b == b'\t').next()?;
    let mut fields = prefix.rsplit(|b| *b == b' ');
    let zone = fields.next()?;
    if zone.len() != 5
        || !matches!(zone[0], b'+' | b'-')
        || !zone[1..].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    std::str::from_utf8(fields.next()?)
        .ok()?
        .parse::<u64>()
        .ok()?
        .checked_mul(1000)
}

// Only the first and last complete reflog record are needed. History and identities stay private.
pub(super) fn lifetime(pin: &Pinned) -> Option<(u64, u64)> {
    use cap_fs_ext::DirExt;
    use std::io::{Read, Seek, SeekFrom};
    let logs = pin.admin_dir().ok()?.open_dir_nofollow("logs").ok()?;
    #[cfg(windows)]
    {
        use cap_std::fs::MetadataExt;
        if logs.dir_metadata().ok()?.file_attributes() & 0x400 != 0 {
            return None;
        }
    }
    let mut file = crate::files::single_regular(&logs, "HEAD", false).ok()?;
    let size = file.metadata().ok()?.len();
    let mut first = Vec::new();
    file.by_ref().take(16384).read_to_end(&mut first).ok()?;
    let oldest = reflog_stamp(&first[..first.iter().position(|b| *b == b'\n')?])?;
    let mut tail = Vec::new();
    file.seek(SeekFrom::Start(size.saturating_sub(16384)))
        .ok()?;
    file.by_ref().take(16384).read_to_end(&mut tail).ok()?;
    let complete = tail.strip_suffix(b"\n")?;
    let start = match complete.iter().rposition(|b| *b == b'\n') {
        Some(i) => i + 1,
        None if size <= 16384 => 0,
        None => return None,
    };
    let latest = &complete[start..];
    Some((oldest, reflog_stamp(latest)?))
}

// Compare the present contents of every changed path. A previously applied and later reverted
// patch must not make an unpushed branch look landed. Tree inspection does not create Git objects.
fn landed(repo: &Repository, head: git2::Oid, base: git2::Oid) -> Result<bool, Fault> {
    let tip = repo
        .find_commit(head)
        .and_then(|c| c.tree())
        .map_err(|_| BAD)?;
    let target = repo
        .find_commit(base)
        .and_then(|c| c.tree())
        .map_err(|_| BAD)?;
    if tip.id() == target.id() {
        return Ok(true);
    }
    let ancestor = match repo.merge_base(head, base) {
        Ok(id) => repo
            .find_commit(id)
            .and_then(|c| c.tree())
            .map_err(|_| BAD)?,
        Err(e) if e.code() == git2::ErrorCode::NotFound => return Ok(false),
        Err(_) => return Err(BAD),
    };
    let delta = repo
        .diff_tree_to_tree(Some(&ancestor), Some(&tip), None)
        .map_err(|_| BAD)?;
    if !(1..=64).contains(&delta.deltas().len()) {
        return Ok(false);
    }
    let entry = |tree: &git2::Tree<'_>, path: &Path| match tree.get_path(path) {
        Ok(e) => Ok(Some((e.id(), e.filemode()))),
        Err(e) if e.code() == git2::ErrorCode::NotFound => Ok(None),
        Err(_) => Err(BAD),
    };
    for d in delta.deltas() {
        for f in [d.old_file(), d.new_file()] {
            let Some(path) = f.path() else {
                return Ok(false);
            };
            if entry(&tip, path)? != entry(&target, path)? {
                return Ok(false);
            }
        }
    }
    Ok(true)
}
pub(super) fn git(
    grants: &Grants,
    choice: &Choice,
    pin: &Pinned,
    store: &Store,
    nested: &[PathBuf],
    at: u64,
) -> Result<Evidence, Fault> {
    let repo = pin.repository()?;
    let mut e = Evidence::absent();
    let mut restricted = nested
        .iter()
        .map(|p| super::super::identity(p))
        .collect::<Result<Vec<_>, _>>()?;
    let whole = grants
        .list
        .iter()
        .find(|g| g.share().path == choice.project.path && g.share().path != pin.share.path);
    let other = if let Some(main) = whole {
        let (_, _, excluded) = main.current(store)?;
        for path in excluded {
            restricted.push(super::super::identity(&path)?);
        }
        Some((&*main.share().path, &main.share().root))
    } else {
        None
    };
    let visible = |name: &str| {
        super::super::status::visible(
            &pin.share.path,
            name,
            nested,
            &restricted,
            &grants.protected,
        )
    };
    let info = rows(&repo, true, visible).map_err(|_| BAD)?;
    let head = repo
        .head()
        .map_err(|_| BAD)?
        .peel_to_commit()
        .map_err(|_| BAD)?
        .id();
    if info["head"].as_str() != Some(&head.to_string()) {
        return Err(BAD);
    }
    let unknown = info["readError"].is_string()
        || info["didHitLimit"] == true
        || !nested.is_empty()
        || repo
            .index()
            .map_err(|_| BAD)?
            .iter()
            .any(|entry| entry.mode == 0o160000);
    let dirty = !info["entries"].as_array().ok_or(BAD)?.is_empty()
        || repo.state() != git2::RepositoryState::Clean;
    e.clean = if unknown { None } else { Some(!dirty) };
    if dirty {
        e.blockers.push("dirty-files");
    }
    if unknown {
        e.blockers.push("git-status-error");
    }
    let tracking = &info["upstreamStatus"];
    let (ahead, behind) = if tracking["hasUpstream"] == true {
        (tracking["ahead"].as_u64(), tracking["behind"].as_u64())
    } else {
        (None, None)
    };
    e.data = json!({"clean":e.clean,"checkedAt":at,"upstreamAhead":ahead,"upstreamBehind":behind});
    let branch_base = base(&repo, store, &choice.project);
    if let Some(base) = branch_base {
        let (unique, _) = repo.graph_ahead_behind(head, base).map_err(|_| BAD)?;
        let landed = unique == 0 || landed(&repo, head, base)?;
        e.data["merge"] = json!({"aheadOfDefault":unique,"headInDefaultBranch":landed});
        if unique == 0 {
            e.reasons.push("unchanged");
        } else if landed {
            e.reasons.push("merged");
        }
        if !landed && (ahead.unwrap_or(1) > 0) {
            e.blockers.push("unpushed-commits");
        }
    } else {
        e.blockers.push("unknown-base");
        if ahead.is_some_and(|n| n > 0) {
            e.blockers.push("unpushed-commits");
        }
    }
    let paths = info["ignoredPaths"].as_array().ok_or(BAD)?;
    let allowed = |dir: &cap_std::fs::Dir| {
        let id = Handle::from_file(dir.try_clone()?.into_std_file())?;
        Ok(!restricted.contains(&id) && !grants.protected.contains(&id))
    };
    let risk = at_risk_entries(
        (&pin.share.path, &pin.share.root),
        other,
        paths.iter().filter_map(Value::as_str),
        !unknown,
        &allowed,
    )
    .map_err(|_| BAD)?;
    if !risk.complete || risk.count > 0 {
        e.blockers.push("ignored-files");
    }
    e.data["atRiskLocalFiles"] = json!({"count":risk.count,"samplePaths":risk.sample_paths.into_iter().take(3).collect::<Vec<_>>(),"complete":risk.complete});
    if pin
        .repository()?
        .head()
        .map_err(|_| BAD)?
        .peel_to_commit()
        .map_err(|_| BAD)?
        .id()
        != head
    {
        return Err(BAD);
    }
    if let Some(main) = whole {
        main.current(store)?;
    }
    Ok(e)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reflog_timestamps_allow_records_without_a_message() {
        for record in [
            &b"old new A <a@localhost> 42 +0000"[..],
            b"old new A <a@localhost> 42 +0000\treset: moving to HEAD",
        ] {
            assert_eq!(reflog_stamp(record), Some(42000));
        }
        assert_eq!(reflog_stamp(b"old new A <a@localhost> bad +0000"), None);
    }
    #[test]
    fn landed_compares_current_contents_after_rewrites_and_reverts() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let repo = Repository::init_bare(dir.path())?;
        let sig = git2::Signature::now("Fixture", "test@localhost")?;
        let commit = |name: &str,
                      a: &[u8],
                      b: &[u8],
                      parent: Option<git2::Oid>|
         -> anyhow::Result<git2::Oid> {
            let mut tree = repo.treebuilder(None)?;
            tree.insert("first", repo.blob(a)?, 0o100644)?;
            tree.insert("second", repo.blob(b)?, 0o100644)?;
            let parent = parent.map(|id| repo.find_commit(id)).transpose()?;
            let tree = repo.find_tree(tree.write()?)?;
            Ok(repo.commit(
                None,
                &sig,
                &sig,
                name,
                &tree,
                &parent.iter().collect::<Vec<_>>(),
            )?)
        };
        let base = commit("base", b"old", b"base", None)?;
        let feature = commit("topic", b"new", b"base", Some(base))?;
        let rewritten = commit("elsewhere", b"new", b"independent", Some(base))?;
        assert_eq!(landed(&repo, feature, rewritten), Ok(true));
        let reverted = commit("revert", b"old", b"independent", Some(rewritten))?;
        assert_eq!(landed(&repo, feature, reverted), Ok(false));
        let altered = commit(
            "different",
            b"changed again",
            b"independent",
            Some(rewritten),
        )?;
        assert_eq!(landed(&repo, feature, altered), Ok(false));
        Ok(())
    }
}
