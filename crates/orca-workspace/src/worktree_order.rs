//! Persist a desktop list's descending ranks in one catalog transaction.
use crate::{Catalog, Project, ProjectKind, Store, invalid, lineage::Checkout};
use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub const MAX_ROWS: usize = 256;

pub struct Target {
    project: PathBuf,
    path: PathBuf,
    physical: Checkout,
    registration: String,
}
impl Target {
    pub fn capture(store: &Store, project: &Project, path: &Path) -> io::Result<Self> {
        if project.kind != ProjectKind::Git
            || !store
                .workspaces(project, false)?
                .iter()
                .any(|w| w.path == path)
        {
            return Err(invalid("Choose an active registered Git worktree"));
        }
        Ok(Self {
            project: project.path.clone(),
            path: path.into(),
            physical: Checkout::read(&project.path, path)?,
            registration: store.grant_repo_settings(project)?,
        })
    }
    fn active(&self, c: &Catalog) -> bool {
        c.projects
            .iter()
            .any(|p| p.kind == ProjectKind::Git && p.path == self.project)
            && c.repo_settings
                .get(&self.project)
                .and_then(|p| p.sharing_registration.as_ref())
                == Some(&self.registration)
            && !c
                .archived
                .get(&self.project)
                .is_some_and(|v| v.contains(&self.project) || v.contains(&self.path))
            && Checkout::read(&self.project, &self.path).is_ok_and(|v| v == self.physical)
    }
}

impl Store {
    pub fn persist_worktree_order(&self, targets: &[&Target]) -> io::Result<usize> {
        if targets.len() > MAX_ROWS {
            return Err(invalid("Choose at most 256 worktrees"));
        }
        if targets.is_empty() {
            return Ok(0);
        }
        self.change_catalog_if(|c| {
            let mut seen = BTreeSet::new();
            let accepted: Vec<_> = targets
                .iter()
                .copied()
                .filter(|t| seen.insert((&t.project, &t.path)) && t.active(c))
                .collect();
            let old: Vec<_> = accepted
                .iter()
                .map(|t| {
                    c.metadata
                        .get(&t.project)
                        .and_then(|p| p.get(&t.path))
                        .and_then(|m| m.runtime_sort_order)
                })
                .collect();
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(io::Error::other)?
                .as_millis()
                .try_into()
                .map_err(io::Error::other)?;
            let ranks = plan(&old, now);
            let mut updated = 0;
            for ((target, old_rank), rank) in accepted.iter().zip(old).zip(ranks) {
                if old_rank != Some(rank) {
                    c.metadata
                        .entry(target.project.clone())
                        .or_default()
                        .entry(target.path.clone())
                        .or_default()
                        .runtime_sort_order = Some(rank);
                    updated += 1;
                }
            }
            Ok((updated, updated != 0))
        })
    }
}

// Keep a longest descending subsequence of saved ranks. The 256-row request bound
// permits a simple dynamic program with an explicit predecessor per retained row.
fn plan(existing: &[Option<i64>], now: i64) -> Vec<i64> {
    let reset = || {
        (0..existing.len())
            .map(|i| now - (i as i64) * 1000)
            .collect()
    };
    // The original wire format is a JavaScript number. Preserve exact integer ranks there.
    const JS_INTEGER_MAX: u64 = (1 << 53) - 1;
    if existing
        .iter()
        .flatten()
        .any(|n| n.unsigned_abs() > JS_INTEGER_MAX)
    {
        return reset();
    }
    let mut runs = vec![(0usize, None); existing.len()];
    let mut end = None;
    for (i, rank) in existing.iter().enumerate() {
        let Some(rank) = rank else { continue };
        let prev = (0..i)
            .filter(|&j| existing[j].is_some_and(|v| v > *rank))
            .max_by_key(|&j| (runs[j].0, existing[j], j));
        runs[i] = (prev.map_or(1, |j| runs[j].0 + 1), prev);
        if end.is_none_or(|j: usize| {
            (runs[i].0, rank, i) >= (runs[j].0, existing[j].as_ref().unwrap(), j)
        }) {
            end = Some(i);
        }
    }
    let mut anchors = Vec::new();
    while let Some(i) = end {
        anchors.push(i);
        end = runs[i].1;
    }
    anchors.reverse();
    if anchors.is_empty() {
        return reset();
    }
    let mut result = Vec::with_capacity(existing.len());
    for next in anchors.into_iter().map(Some).chain([None]) {
        let count = next.unwrap_or(existing.len()) - result.len();
        let upper = result.last().copied().map(i128::from);
        let lower = next.and_then(|i| existing[i]).map(i128::from);
        let n = count as i128 + 1;
        if matches!((upper,lower),(Some(u),Some(l)) if u-l < n) {
            return reset();
        }
        for k in 1..n {
            let rank = match (upper, lower) {
                (Some(u), Some(l)) => u - ((u - l) * k + n / 2) / n,
                (None, Some(l)) => i128::from(now).max(l + (n - 1) * 1000) - (k - 1) * 1000,
                (Some(u), None) => u - k * 1000,
                (None, None) => unreachable!(),
            };
            let Ok(rank) = i64::try_from(rank) else {
                return reset();
            };
            if rank.unsigned_abs() > JS_INTEGER_MAX {
                return reset();
            }
            result.push(rank);
        }
        if let Some(i) = next {
            result.push(existing[i].unwrap());
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stable_anchors_whole_ranks_and_tight_or_extreme_gaps() {
        assert_eq!(plan(&[None, None, None], 5000), [5000, 4000, 3000]);
        assert_eq!(
            plan(&[Some(4000), None, Some(3000)], 7000),
            [4000, 3500, 3000]
        );
        assert_eq!(
            plan(&[Some(1000), Some(2000), Some(3000)], 7000),
            [7000, 6000, 3000]
        );
        assert_eq!(plan(&[Some(8), None, Some(7)], 7000), [7000, 6000, 5000]);
        assert_eq!(plan(&[None, Some(i64::MAX)], 7000), [7000, 6000]);
        assert_eq!(plan(&[Some(i64::MIN), None], 7000), [7000, 6000]);
    }
}
