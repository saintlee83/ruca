//! Paged, owner-only search of the local vault, and of the copy of the sessions outside Ruca. Every
//! response belongs to one query, sort order, folder scope and set of providers.
use super::{Job, PAGE, Row, View, row, transcripts::outside};
use eframe::egui::Context;
use ruca_sessions::{
    Store,
    chat::vault::{
        outside::Match,
        runtime_search::{Filters, Request},
    },
};
use std::{
    collections::HashSet,
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub(super) const DEBOUNCE: Duration = Duration::from_millis(125);

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Query {
    text: String,
    folder: Option<PathBuf>,
    agents: Vec<String>,
    newest: bool,
    /// The sessions outside Ruca are searched too.
    outside: bool,
}

impl Query {
    pub(super) fn new(
        text: &str,
        workspace: &Path,
        everywhere: bool,
        view: &View,
        outside: bool,
    ) -> Option<Self> {
        if view.empty() || !text.chars().any(char::is_alphanumeric) {
            // An empty filters.agents means *all* agents in the runtime.
            return None;
        }
        Some(Self {
            text: text.trim().into(),
            folder: (!everywhere).then(|| workspace.to_owned()),
            agents: view.agents(),
            newest: view.newest,
            outside,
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

/// Where the next page begins. None for the first.
#[derive(Clone, Default)]
struct Next {
    /// Of the store's sessions, if there are more.
    cursor: Option<String>,
    /// Of the others, all that are not shown yet.
    outside: Vec<Match>,
}

impl Next {
    fn any(&self) -> bool {
        self.cursor.is_some() || !self.outside.is_empty()
    }
}

/// A page of both kinds of sessions.
struct Both {
    /// None if the store has no more.
    stored: Option<Page>,
    outside: Vec<Row>,
    next: Next,
}

impl Query {
    fn both(&self, store: &Store, from: Option<Next>) -> io::Result<Both> {
        let first = from.is_none();
        let mut next = from.unwrap_or_default();
        let stored = (first || next.cursor.is_some())
            .then(|| self.page(store, next.cursor.take()))
            .transpose()?;
        let first = first || stored.as_ref().is_some_and(|page| page.restarted);
        if self.outside && (first || !next.outside.is_empty()) {
            let folder = self.folder.as_deref();
            let folder = folder.map(super::folder_scope).transpose()?;
            let found = outside::find(
                store,
                &self.text,
                &self.agents,
                folder.as_deref(),
                self.newest,
            )?;
            // A session can have changed, moved or gone since the page before.
            let left = std::mem::replace(&mut next.outside, found);
            if !first {
                let left: HashSet<_> = left.iter().map(|m| (&m.agent, &m.session)).collect();
                next.outside
                    .retain(|m| left.contains(&(&m.agent, &m.session)));
            }
        }
        let mut rows = vec![];
        // One that went since it was found takes no place.
        while rows.len() < PAGE && !next.outside.is_empty() {
            let some = (PAGE - rows.len()).min(next.outside.len());
            let some: Vec<_> = next.outside.drain(..some).collect();
            rows.extend(outside::rows(store, &some, &self.text)?);
        }
        next.cursor = stored.as_ref().and_then(|page| page.next.clone());
        Ok(Both {
            stored,
            outside: rows,
            next,
        })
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
    job: Option<Job<Both>>,
    requested: Option<Instant>,
    /// None before the first page.
    next: Option<Next>,
    /// How many pages were read.
    pages: usize,
    /// The matches of the store's sessions, and of the others.
    stored: Vec<Row>,
    outside: Vec<Row>,
    /// Both in one order.
    pub rows: Vec<Row>,
    pub generation: Option<u64>,
    pub truncated: bool,
    /// The index lacked messages.
    pub incomplete: bool,
    pub restarted: bool,
    pub error: Option<String>,
}

impl Results {
    /// Asks once more. The rows stay until the answer is there, so that nothing jumps.
    pub fn again(&mut self) {
        (self.job, self.next, self.pages, self.error) = (None, None, 0, None);
        // Or the index would be looked at for the old answer, and that asks once more.
        self.incomplete = false;
        self.requested = self.query.as_ref().map(|_| Instant::now());
    }

    pub fn loading(&self) -> bool {
        self.job.is_some() || self.requested.is_some()
    }
    pub fn has_more(&self) -> bool {
        self.next.as_ref().is_some_and(Next::any)
    }

    /// Asks once more as other sessions can match now, unless the user went on to further pages.
    pub(super) fn refresh(&mut self) {
        if self.pages <= 1 && self.error.is_none() {
            self.again();
        }
    }

    /// Puts both kinds of matches in one order, in which a further page only adds.
    fn merge(&mut self) {
        self.rows.clear();
        let (stored, outside) = (self.stored.iter(), self.outside.iter());
        if !self.query.as_ref().is_some_and(|query| query.newest) {
            // The scores of two indexes do not compare: the best of each, then the second ones.
            let (mut stored, mut outside) = (stored, outside);
            loop {
                let pair = [stored.next(), outside.next()];
                if pair.iter().all(Option::is_none) {
                    return;
                }
                self.rows.extend(pair.into_iter().flatten().cloned());
            }
        }
        let next = self.next.clone().unwrap_or_default();
        // What is older than all of a kind with further pages comes with those. Not than its last
        // row: that can be of a session that went on since it was copied.
        let from = |more: bool, rows: &[Row]| {
            let oldest = rows.iter().map(|row| row.updated_ms).min();
            oldest.filter(|_| more).unwrap_or_default()
        };
        let from = from(next.cursor.is_some(), &self.stored)
            .max(from(!next.outside.is_empty(), &self.outside));
        let both = stored.chain(outside);
        self.rows
            .extend(both.filter(|row| row.updated_ms >= from).cloned());
        self.rows
            .sort_by_key(|row| std::cmp::Reverse(row.updated_ms));
    }

    /// `listed` are the sessions outside Ruca as the list has them.
    pub(super) fn update(
        &mut self,
        ctx: &Context,
        store: &Store,
        query: Option<Query>,
        listed: &[Row],
    ) {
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
            Ok(both) => {
                let restarted = both.stored.as_ref().is_some_and(|page| page.restarted);
                if self.next.is_none() || restarted {
                    self.stored.clear();
                    self.outside.clear();
                    self.pages = 0;
                }
                self.pages += 1;
                self.outside.extend(both.outside.into_iter().map(|found| {
                    // The list knows its name and subagents of now.
                    match listed.iter().find(|row| row.chat == found.chat) {
                        Some(row) => Row {
                            preview: found.preview,
                            ..row.clone()
                        },
                        None => found,
                    }
                }));
                self.next = Some(both.next);
                self.restarted = restarted;
                if let Some(page) = both.stored {
                    self.stored.extend(page.rows);
                    self.generation = page.generation;
                    self.truncated = page.truncated;
                    self.incomplete = page.incomplete;
                }
                self.merge();
                self.error = None;
            }
            Err(err) => {
                if err.kind() == io::ErrorKind::PermissionDenied {
                    self.rows.clear();
                    self.stored.clear();
                    self.outside.clear();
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
        let from = self.next.clone();
        let store = store.clone();
        self.error = None;
        self.job = Some(Job::start(ctx, move || query.both(&store, from)));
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
        let relevant = Query::new("needle", &a, false, &view, false).unwrap();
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
            ids(Query::new("needle", &a, false, &view, false).unwrap())?,
            [second, first]
        );
        assert_eq!(
            ids(Query::new("needle", &a, true, &view, false).unwrap())?,
            [elsewhere, second, first]
        );
        view.disabled.insert("codex".into());
        assert_eq!(
            ids(Query::new("needle", &a, true, &view, false).unwrap())?,
            [first]
        );
        view.disabled = super::super::view::AGENTS
            .into_iter()
            .map(|(id, _)| id.into())
            .collect();
        assert!(Query::new("needle", &a, true, &view, false).is_none());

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
            Ok(Query::new("needle", folder, false, view, false)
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
        let settle = |results: &mut Results, before| {
            let deadline = Instant::now() + Duration::from_secs(60);
            loop {
                let query = Query::new("needle", temp.path(), true, &view, false);
                results.update(&ctx, &store, query, &[]);
                if !results.loading() {
                    break;
                }
                assert_eq!(results.rows.len(), before);
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(4));
            }
            assert_eq!(results.rows.len(), 1);
        };
        settle(&mut results, 0);
        results.incomplete = true;
        results.again();
        assert!(!results.incomplete);
        settle(&mut results, 1);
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
            let query = Query::new("needle", &folder, false, &view, false).unwrap();
            assert!(query.page(&store, None).is_err(), "{folder:?}");
        }
        let all = Query::new("needle", work, true, &view, false)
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
        let query = Query::new("match", root, false, &view, false).unwrap();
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

    #[test]
    fn a_further_page_goes_by_what_the_sessions_outside_are_by_then() -> io::Result<()> {
        use ruca_sessions::chat::vault::outside::Session;
        let temp = tempfile::tempdir()?;
        let root = ruca_workspace::canonical_path(temp.path())?;
        let [work, other] = ["work", "other"].map(|name| root.join(name));
        fs::create_dir(&work)?;
        fs::create_dir(&other)?;
        let store = Store::at(&root.join("profile"))?;
        let chats = store.chats()?;
        chats.configure_vault_search(true)?;
        chats.search_outside(true)?;
        let mut copy = chats.outside()?.unwrap();
        let session = |n: usize, cwd: &Path, said: &str| Session {
            path: format!("/agent/{n}"),
            stamp: (1, 1),
            agent: "claude".into(),
            session: format!("s{n}"),
            cwd: cwd.to_str().unwrap().into(),
            held: false,
            updated_ms: n as u64,
            modified_ms: n as u64,
            about: json!({"title": "A", "updated": n, "log": root}).to_string(),
            said: Some(vec![(true, said.into())]),
        };
        let all = (0..PAGE + 4).map(|n| session(n, &work, "needle"));
        copy.add(all.collect())?;
        let view = View {
            newest: true,
            ..Default::default()
        };
        let query = Query::new("needle", &work, false, &view, true).unwrap();
        let first = query.both(&store, None)?;
        assert_eq!(first.outside.len(), PAGE);
        copy.add(vec![
            session(3, &other, "needle"),
            session(2, &work, "nothing"),
            session(PAGE + 9, &work, "needle"),
        ])?;
        let then = query.both(&store, Some(first.next))?;
        let ids: Vec<_> = then.outside.iter().map(|row| &row.session).collect();
        assert_eq!(ids, ["s1", "s0"]);
        assert!(!then.next.any());
        Ok(())
    }

    #[test]
    fn matches_of_both_kinds_keep_their_places_when_a_further_page_comes() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let at = |kind: &str, second: u64| Row {
            session: format!("{kind}{second}"),
            updated_ms: second,
            ..row(ruca_sessions::Uuid::new_v4(), &json!({}))
        };
        let shown = |results: &Results| -> Vec<String> {
            results.rows.iter().map(|row| row.session.clone()).collect()
        };
        for (newest, first, then) in [
            // What is older than 7 waits for the store's next page.
            (true, "s9 o8 s7", "s9 o8 s7 s6 o5"),
            (false, "s9 o8 s7 o5", "s9 o8 s7 o5 s6"),
        ] {
            let view = View {
                newest,
                ..Default::default()
            };
            let mut results = Results {
                query: Query::new("a", temp.path(), true, &view, true),
                next: Some(Next {
                    cursor: Some("more".into()),
                    outside: vec![],
                }),
                stored: vec![at("s", 9), at("s", 7)],
                outside: vec![at("o", 8), at("o", 5)],
                ..Default::default()
            };
            results.merge();
            assert_eq!(shown(&results).join(" "), first);
            results.next = Some(Next::default());
            results.stored.push(at("s", 6));
            results.merge();
            assert_eq!(shown(&results).join(" "), then);

            // The last one of a page went on since it was copied.
            results.stored.push(at("s", 20));
            results.next = Some(Next {
                cursor: Some("more".into()),
                outside: vec![],
            });
            results.merge();
            assert!(shown(&results).contains(&"s9".into()));
        }
        Ok(())
    }
}
