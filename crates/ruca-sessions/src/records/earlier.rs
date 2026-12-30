//! A missing directory may just be on a disconnected disk. Nothing here removes a
//! workspace or stops a terminal. Only the records named in a review can go.
use super::*;
use std::collections::{BTreeMap, HashSet};

/// One set of saved terminal output offered to its owner for review.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Earlier {
    workspace: PathBuf,
    terminals: Vec<(Uuid, u64)>,
    bytes: u64,
}

impl Earlier {
    pub fn workspace(&self) -> &Path {
        &self.workspace
    }

    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// The ID and creation time of each terminal, newest first.
    pub fn terminals(&self) -> &[(Uuid, u64)] {
        &self.terminals
    }
}

fn missing(path: &Path) -> bool {
    // Do not follow a replacement link, even one whose target is absent.
    path.is_absolute()
        && path.to_str().is_some_and(|text| {
            !text.chars().any(|c| {
                c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
        })
        && fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
}

impl Store {
    /// Only ended terminals of a desktop workspace. Old records whose purpose is
    /// unknown, and anything still referenced by a tab, chat or run, stay out.
    pub fn earlier_output(&self, placed: impl Fn(Uuid) -> bool) -> io::Result<Vec<Earlier>> {
        let mut groups = BTreeMap::<PathBuf, Vec<_>>::new();
        let mut candidates = vec![];
        let mut present = HashSet::new();
        for (info, owner) in self.list_for_desktop(|_| true)? {
            let Some(owner) = owner else { continue };
            let path = simplified_path(&owner);
            if !matches!(info.state, State::Exited | State::Stopped | State::Failed)
                || info.unread()
                || placed(info.id)
                || !simplified_path(&info.cwd).starts_with(path)
                || present.contains(path)
            {
                continue;
            }
            if !groups.contains_key(path) && !missing(path) {
                present.insert(path.to_owned());
                continue;
            }
            if !self
                .earlier_terminal(info.id, path, info.created_ms)
                .unwrap_or(false)
            {
                continue;
            }
            candidates.push(info.id);
            groups
                .entry(path.to_owned())
                .or_default()
                .push((info.id, info.created_ms));
        }
        if candidates.is_empty() {
            return Ok(vec![]);
        }
        let used: HashSet<_> = self
            .chats()?
            .terminals_in_use(&candidates)?
            .into_iter()
            .collect();
        let mut rows = vec![];
        for (workspace, mut terminals) in groups {
            terminals.retain(|(id, _)| !used.contains(id));
            if !terminals.is_empty() {
                let bytes = terminals
                    .iter()
                    .map(|(id, _)| size(&self.root.join(id.to_string())))
                    .sum();
                rows.push(Earlier {
                    workspace,
                    terminals,
                    bytes,
                });
            }
        }
        Ok(rows)
    }

    fn earlier_terminal(&self, id: Uuid, path: &Path, created: u64) -> io::Result<bool> {
        let session = self.open(id)?;
        let info = session.info()?;
        if info.created_ms != created
            || !matches!(info.state, State::Exited | State::Stopped | State::Failed)
            || !simplified_path(&info.cwd).starts_with(path)
            || session
                .desktop_workspace()?
                .is_none_or(|p| simplified_path(&p) != path)
            || !plain(&session)?
            || !session
                .db
                .table_exists(None, "workspace_activity")
                .map_err(db_err)?
        {
            return Ok(false);
        }
        session.db.query_row(
            "SELECT count(*)=1 AND count(*) FILTER (WHERE interactive=1)=1 FROM workspace_activity",
            [], |r| r.get(0),
        ).map_err(db_err)
    }

    /// Delete only the reviewed set. A folder that has returned, a newly
    /// referenced terminal or a changed session cancels the request.
    pub fn delete_earlier_output(
        &self,
        reviewed: &Earlier,
        placed: impl Fn(Uuid) -> bool,
    ) -> io::Result<()> {
        let changed =
            || invalid("The workspace or its terminals changed. Review the saved output again.");
        let ids: Vec<_> = reviewed.terminals.iter().map(|(id, _)| *id).collect();
        if !self.chats()?.terminals_in_use(&ids)?.is_empty() {
            return Err(changed());
        }
        for &(id, created) in &reviewed.terminals {
            if placed(id) || !self.earlier_terminal(id, &reviewed.workspace, created)? {
                return Err(changed());
            }
        }
        if !missing(&reviewed.workspace) {
            return Err(changed());
        }
        let chats = self.chats()?;
        let until = Instant::now() + Duration::from_secs(5);
        for &(id, created) in &reviewed.terminals {
            self.delete_record(id, until, |from, to| {
                if placed(id) || !self.earlier_terminal(id, &reviewed.workspace, created)? {
                    return Err(changed());
                }
                chats.when_unused(id, || {
                    if !missing(&reviewed.workspace) {
                        return Err(changed());
                    }
                    fs::rename(from, to)
                })
            })?;
        }
        Ok(())
    }
}
