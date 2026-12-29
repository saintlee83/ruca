//! Paged, owner-only search of the local vault. Every response belongs to
//! one query, sort order, folder scope and set of providers.
use super::{Job, PAGE, Row, View, row};
use eframe::egui::Context;
use ruca_sessions::{
    Store,
    chat::vault::runtime_search::{Filters, Request},
};
use std::{
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub(super) const DEBOUNCE: Duration = Duration::from_millis(125);

#[derive(Clone, Debug, PartialEq)]
struct Query {
    text: String,
    folder: Option<PathBuf>,
    agents: Vec<String>,
    newest: bool,
}

impl Query {
    fn new(text: &str, workspace: &Path, everywhere: bool, view: &View) -> Option<Self> {
        if view.empty() || !text.chars().any(char::is_alphanumeric) {
            // An empty filters.agents means *all* agents in the runtime.
            return None;
        }
        Some(Self {
            text: text.trim().into(),
            folder: (!everywhere).then(|| workspace.to_owned()),
            agents: view.agents(),
            newest: view.newest,
        })
    }

    fn page(&self, store: &Store, cursor: Option<String>) -> io::Result<Page> {
        let folder = self
            .folder
            .as_deref()
            .map(super::folder_scope)
            .transpose()?;
        let chats = store.chats()?;
        let mut cursor = cursor;
        let mut restarted = false;
        loop {
            let request = Request {
                query: self.text.clone(),
                scope: None,
                freshness: None,
                cursor: cursor.clone(),
                limit: Some(PAGE as f64),
                filters: Filters {
                    agents: self.agents.clone(),
                    sort: Some(if self.newest { "newest" } else { "relevance" }.into()),
                    scope_paths: folder.iter().cloned().collect(),
                    since: None,
                },
                supported_agents: None,
                within: None,
            };
            let result = chats.local_vault_search(request)?;
            let status = result.status;
            match status["kind"].as_str() {
                Some("results") => {
                    return Ok(Page {
                        rows: result
                            .hits
                            .into_iter()
                            .map(|(id, hit)| row(id, &hit))
                            .collect(),
                        next: status["page"]["cursor"].as_str().map(str::to_owned),
                        generation: status["generation"].as_u64(),
                        truncated: status["truncated"]["candidates"] == true
                            || status["truncated"]["query"] == true,
                        incomplete: status["truncated"]["freshness"] == true,
                        restarted,
                    });
                }
                Some("stale-cursor" | "malformed-cursor") if cursor.is_some() => {
                    // The old page boundary is no longer valid. Re-read page
                    // one and replace the old rows without appending duplicates.
                    cursor = None;
                    restarted = true;
                }
                Some("unavailable") if status["reason"] == "disabled" => {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "Search inside Ruca's chats is off.",
                    ));
                }
                _ => return Err(io::Error::other("Session search is unavailable.")),
            }
        }
    }
}

struct Page {
    rows: Vec<Row>,
    next: Option<String>,
    generation: Option<u64>,
    truncated: bool,
    incomplete: bool,
    restarted: bool,
}

#[derive(Default)]
pub struct Results {
    query: Option<Query>,
    job: Option<Job<Page>>,
    requested: Option<Instant>,
    next: Option<String>,
    pub rows: Vec<Row>,
    pub generation: Option<u64>,
    pub truncated: bool,
    /// The index lacked messages.
    pub incomplete: bool,
    pub restarted: bool,
    pub error: Option<String>,
    /// The next answer takes the place of the rows.
    replace: bool,
}

impl Results {
    /// Asks once more. The rows stay until the answer is there, so that nothing jumps.
    pub fn again(&mut self) {
        *self = Self {
            requested: self.query.as_ref().map(|_| Instant::now()),
            query: self.query.take(),
            rows: std::mem::take(&mut self.rows),
            replace: true,
            ..Default::default()
        };
    }

    pub fn loading(&self) -> bool {
        self.job.is_some() || self.requested.is_some()
    }
    pub fn has_more(&self) -> bool {
        self.next.is_some()
    }

    pub fn update(
        &mut self,
        ctx: &Context,
        store: &Store,
        text: &str,
        workspace: &Path,
        everywhere: bool,
        view: &View,
    ) {
        let query = Query::new(text, workspace, everywhere, view);
        if query != self.query {
            *self = Self {
                requested: query.as_ref().map(|_| Instant::now()),
                query,
                ..Default::default()
            };
        }
        if let Some(at) = self.requested {
            let wait = DEBOUNCE.saturating_sub(at.elapsed());
            if wait.is_zero() {
                self.requested = None;
                self.load(ctx, store);
            } else {
                ctx.request_repaint_after(wait);
            }
        }
        let Some(result) = self.job.as_ref().and_then(Job::poll) else {
            return;
        };
        self.job = None;
        match result {
            Ok(page) => {
                if std::mem::take(&mut self.replace) || page.restarted {
                    self.rows.clear();
                }
                self.rows.extend(page.rows);
                self.next = page.next;
                self.generation = page.generation;
                self.restarted = page.restarted;
                self.truncated = page.truncated;
                self.incomplete = page.incomplete;
                self.error = None;
            }
            Err(err) => {
                if err.kind() == io::ErrorKind::PermissionDenied {
                    self.rows.clear();
                    self.next = None;
                }
                self.error = Some(err.to_string());
            }
        }
    }

    pub fn load(&mut self, ctx: &Context, store: &Store) {
        let Some(query) = self.query.clone().filter(|_| !self.loading()) else {
            return;
        };
        let cursor = self.next.clone();
        let store = store.clone();
        self.error = None;
        self.job = Some(Job::start(ctx, move || query.page(&store, cursor)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_list::fixture;
    use ruca_sessions::chat::Provider;
    use serde_json::json;
    use std::fs;

    #[test]
    fn local_sorting_and_scope_follow_the_vault_without_leaking_chat_ids() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path();
        let a = home.join("a");
        let b = home.join("b");
        fs::create_dir_all(a.join("nested"))?;
        fs::create_dir(&b)?;
        let store = Store::at(home)?;
        let chats = store.chats()?;
        let first = fixture(
            &store,
            &a,
            Provider::Claude,
            "needle needle needle needle",
            1,
        )?;
        let second = fixture(
            &store,
            &a.join("nested"),
            Provider::Codex,
            &format!("needle {}", "other ".repeat(60)),
            2,
        )?;
        let elsewhere = fixture(&store, &b, Provider::Codex, "needle elsewhere", 3)?;
        let mut view = View::default();
        let relevant = Query::new("needle", &a, false, &view).unwrap();
        assert!(
            matches!(relevant.page(&store,None), Err(err) if err.kind()==io::ErrorKind::PermissionDenied)
        );
        assert!(!chats.search_status()?.initialized);
        chats.configure_vault_search(true)?;
        let ids = |q: Query| -> io::Result<Vec<_>> {
            Ok(q.page(&store, None)?
                .rows
                .iter()
                .map(|row| row.chat)
                .collect())
        };
        assert_eq!(ids(relevant)?, [first, second]);
        view.newest = true;
        assert_eq!(
            ids(Query::new("needle", &a, false, &view).unwrap())?,
            [second, first]
        );
        assert_eq!(
            ids(Query::new("needle", &a, true, &view).unwrap())?,
            [elsewhere, second, first]
        );
        view.disabled.insert("codex".into());
        assert_eq!(
            ids(Query::new("needle", &a, true, &view).unwrap())?,
            [first]
        );
        view.disabled = super::super::view::AGENTS
            .into_iter()
            .map(|(id, _)| id.into())
            .collect();
        assert!(Query::new("needle", &a, true, &view).is_none());

        let query = || serde_json::from_value(json!({"query":"needle", "limit":2})).unwrap();
        let remote = chats.runtime_search(query(), None)?;
        let local = chats.local_vault_search(query())?;
        assert_eq!(local.hits.len(), 2);
        assert!(local.status["page"]["hasMore"] == true);
        for (index, (id, hit)) in local.hits.iter().enumerate() {
            assert_eq!(&remote["hits"][index], hit);
            assert!(!remote.to_string().contains(&id.to_string()));
        }
        Ok(())
    }

    #[test]
    fn local_folder_aliases_match_saved_and_indexed_sessions_without_matching_a_sibling()
    -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let selected = temp.path().join("Workspace");
        let sibling = temp.path().join("Workspace-extra");
        fs::create_dir_all(selected.join("src"))?;
        fs::create_dir(&sibling)?;
        #[cfg(unix)]
        let alias = {
            let alias = temp.path().join("alias");
            std::os::unix::fs::symlink(&selected, &alias)?;
            alias
        };
        #[cfg(windows)]
        let alias = {
            // A Windows temporary directory can itself contain an 8.3 name.
            // Use another spelling only when it identifies the exact same folder.
            let upper = temp.path().join("WORKSPACE");
            if upper.canonicalize().ok().as_ref() == Some(&selected.canonicalize()?) {
                upper
            } else {
                selected.clone()
            }
        };
        let store = Store::at(&temp.path().join("profile"))?;
        let chats = store.chats()?;
        let native = chats.create(&alias, Provider::Codex)?;
        let direct = fixture(&store, &alias, Provider::Claude, "needle", 1)?;
        let child = fixture(&store, &alias.join("src"), Provider::Codex, "needle", 2)?;
        let foreign = fixture(&store, &sibling, Provider::Codex, "needle", 3)?;
        chats.configure_vault_search(true)?;

        let mut view = View {
            newest: true,
            ..Default::default()
        };
        let search = |folder: &Path, view: &View| -> io::Result<Vec<ruca_sessions::Uuid>> {
            Ok(Query::new("needle", folder, false, view)
                .unwrap()
                .page(&store, None)?
                .rows
                .iter()
                .map(|row| row.chat)
                .collect())
        };
        assert_eq!(search(&alias, &view)?, [child, direct]);
        assert_eq!(search(&selected.canonicalize()?, &view)?, [child, direct]);
        assert_eq!(search(&sibling, &view)?, [foreign]);
        view.disabled.insert("claude".into());
        assert_eq!(search(&alias, &view)?, [child]);

        let ctx = Context::default();
        let mut list = crate::agent_list::AgentList::default();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(err) = list.refresh(&ctx, &store, &alias, false) {
                return Err(err);
            }
            if !list.loading() {
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(4));
        }
        let ids = list
            .rows
            .iter()
            .map(|row| row.chat)
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(ids, [native, direct, child].into_iter().collect());
        Ok(())
    }

    #[test]
    fn rows_stay_until_the_answer_to_a_search_that_is_asked_again() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::at(temp.path())?;
        fixture(&store, temp.path(), Provider::Codex, "needle", 1)?;
        store.chats()?.configure_vault_search(true)?;
        let (ctx, view) = (Context::default(), View::default());
        let mut results = Results::default();
        let settle = |results: &mut Results| {
            let deadline = Instant::now() + Duration::from_secs(60);
            loop {
                results.update(&ctx, &store, "needle", temp.path(), true, &view);
                if !results.loading() {
                    break;
                }
                assert_eq!(results.rows.len(), usize::from(results.replace));
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(4));
            }
            assert_eq!(results.rows.len(), 1);
        };
        settle(&mut results);
        results.again();
        settle(&mut results);
        assert!(!results.replace);
        Ok(())
    }

    #[test]
    fn an_invalid_local_scope_never_becomes_an_unfiltered_query() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let work = temp.path();
        let store = Store::at(work)?;
        fixture(&store, work, Provider::Codex, "needle", 1)?;
        store.chats()?.configure_vault_search(true)?;
        let file = work.join("file");
        fs::write(&file, "not a directory")?;
        let view = View::default();
        for folder in [
            PathBuf::from("relative"),
            work.join("missing"),
            work.join(".."),
            file,
        ] {
            let query = Query::new("needle", &folder, false, &view).unwrap();
            assert!(query.page(&store, None).is_err(), "{folder:?}");
        }
        let all = Query::new("needle", work, true, &view)
            .unwrap()
            .page(&store, None)?;
        assert_eq!(all.rows.len(), 1);
        Ok(())
    }

    #[test]
    fn paging_is_complete_and_stale_cursors_restart_with_one_consistent_generation()
    -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let store = Store::at(root)?;
        let mut original = Vec::new();
        for i in 0..PAGE + 3 {
            original.push(fixture(&store, root, Provider::Claude, "match", i as u8)?);
        }
        store.chats()?.configure_vault_search(true)?;
        let view = View {
            newest: true,
            ..Default::default()
        };
        let query = Query::new("match", root, false, &view).unwrap();
        let first = query.page(&store, None)?;
        assert_eq!(first.rows.len(), PAGE);
        let cursor = first.next.unwrap();
        let last = query.page(&store, Some(cursor.clone()))?;
        assert!(!last.restarted && last.next.is_none());
        assert_eq!(
            first
                .rows
                .iter()
                .chain(&last.rows)
                .map(|r| r.chat)
                .collect::<Vec<_>>(),
            original.into_iter().rev().collect::<Vec<_>>()
        );
        let latest = fixture(&store, root, Provider::Codex, "match newest", 55)?;
        let refreshed = query.page(&store, Some(cursor))?;
        assert!(refreshed.restarted);
        assert_eq!(refreshed.rows[0].chat, latest);
        assert_eq!(refreshed.rows.len(), PAGE);
        Ok(())
    }
}
