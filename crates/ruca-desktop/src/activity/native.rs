//! Activity tracks only conversations backed by a live workspace tab.
//! Titles come from that tab, never from a profile-wide transcript scan.
use super::{Desktop, Tab, Thread, ThreadKey};
use crate::{Page, chat::Chat, job::Job};
use eframe::egui::Context;
use ruca_sessions::{Uuid, chat::activity::Snapshot};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct Feed {
    rows: HashMap<Uuid, Cached>,
    job: Option<Job<Vec<(Uuid, PathBuf, Snapshot)>>>,
    requested: BTreeMap<Uuid, PathBuf>,
    last: Option<Instant>,
    started: Started,
    read_through: HashMap<Uuid, u64>,
}

struct Started(u64);

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_millis() as u64)
}

impl Default for Started {
    fn default() -> Self {
        Self(now_ms())
    }
}

struct Cached {
    workspace: PathBuf,
    snapshot: Snapshot,
    unseen: bool,
    changed: Instant,
}

impl Cached {
    fn working(&self) -> bool {
        matches!(self.snapshot.state.as_str(), "queued" | "running")
    }

    fn status(&self) -> &'static str {
        if self.working() {
            "Working"
        } else if !self.unseen {
            "Idle"
        } else if self.snapshot.state == "completed" {
            "Done"
        } else {
            "Needs attention"
        }
    }
}

impl Feed {
    pub(super) fn read(&mut self, id: Uuid) {
        self.read_through.insert(id, now_ms());
        if let Some(chat) = self.rows.get_mut(&id) {
            chat.unseen = false;
        }
    }

    fn accept(&mut self, rows: Vec<(Uuid, PathBuf, Snapshot)>, current: Option<Uuid>) {
        let mut previous = std::mem::take(&mut self.rows);
        for (id, workspace, snapshot) in rows {
            let old = previous
                .remove(&id)
                .filter(|row| row.workspace == workspace);
            let mut next = match old {
                Some(old) if old.snapshot == snapshot => old,
                old => {
                    // A fast first turn can go straight from empty to complete.
                    // A promoted draft may even finish before its first poll.
                    let new_result = old.is_some()
                        || snapshot
                            .finished_ms
                            .is_some_and(|time| time >= self.started.0);
                    let already_seen = snapshot
                        .finished_ms
                        .zip(self.read_through.get(&id))
                        .is_some_and(|(time, seen)| time <= *seen);
                    Cached {
                        workspace,
                        unseen: snapshot.turn.is_some()
                            && new_result
                            && !already_seen
                            && !matches!(snapshot.state.as_str(), "queued" | "running"),
                        snapshot,
                        changed: Instant::now(),
                    }
                }
            };
            if current == Some(id) {
                next.unseen = false;
            }
            self.rows.insert(id, next);
        }
    }
}

impl Desktop {
    fn current_chat_id(&self) -> Option<Uuid> {
        if self.page != Page::Workbench {
            return None;
        }
        match self.front_tab()? {
            Tab::Conversation(id, _) => Some(*id),
            Tab::Chat => self
                .chat_panes
                .get(self.workspace.as_ref()?)?
                .conversation(),
            _ => None,
        }
    }

    fn chat_index(&self, workspace: &Path, chat: Uuid) -> Option<usize> {
        let tabs = self.benches.get(workspace)?;
        let matches = |tab: &Tab| match tab {
            Tab::Conversation(id, _) => *id == chat,
            Tab::Chat => self.chat_panes.get(workspace).and_then(Chat::conversation) == Some(chat),
            _ => false,
        };
        if tabs.front().is_some_and(matches) {
            Some(tabs.front)
        } else {
            tabs.list.iter().position(matches)
        }
    }

    pub(crate) fn poll_chat_activity(&mut self, ctx: &Context) {
        let mut targets = BTreeMap::new();
        for (workspace, tabs) in &self.benches {
            for tab in &tabs.list {
                let id = match tab {
                    Tab::Conversation(id, _) => Some(*id),
                    Tab::Chat => self.chat_panes.get(workspace).and_then(Chat::conversation),
                    _ => None,
                };
                if let Some(id) = id {
                    targets.insert(id, workspace.clone());
                }
            }
        }
        let active = self.current_chat_id().filter(|_| ctx.input(|i| i.focused));
        let feed = &mut self.inbox.native;
        if targets.is_empty() {
            feed.rows.clear();
            feed.read_through.clear();
            feed.requested.clear();
            feed.job = None;
            feed.last = None;
            return;
        }
        if targets != feed.requested {
            feed.read_through.retain(|key, _| targets.contains_key(key));
        }
        if let Some(id) = active {
            feed.read(id);
        }
        if let Some(result) = feed.job.as_ref().and_then(Job::poll) {
            feed.job = None;
            if targets == feed.requested
                && let Ok(rows) = result
            {
                feed.accept(rows, active);
            }
        }
        let delay = if self.activity_view || feed.rows.values().any(Cached::working) {
            Duration::from_secs(2)
        } else {
            Duration::from_secs(10)
        };
        if feed.job.is_some() {
            return;
        }
        if targets == feed.requested
            && let Some(at) = feed.last
            && at.elapsed() < delay
        {
            ctx.request_repaint_after(delay.saturating_sub(at.elapsed()));
            return;
        }
        feed.rows
            .retain(|id, row| targets.get(id) == Some(&row.workspace));
        feed.requested = targets.clone();
        feed.last = Some(Instant::now());
        let sessions = self.sessions.clone();
        feed.job = Some(Job::start(ctx, move || {
            let chats = sessions.chats()?;
            let mut rows = Vec::new();
            for (id, path) in targets {
                if let Some(snapshot) = chats.activity_snapshot(id)?
                    && path.canonicalize().is_ok_and(|cwd| cwd == snapshot.cwd)
                {
                    rows.push((id, path, snapshot));
                }
            }
            Ok(rows)
        }));
    }

    pub(super) fn add_chat_threads(&self, rows: &mut Vec<Thread>) {
        for (&id, chat) in &self.inbox.native.rows {
            if chat.snapshot.turn.is_none() {
                continue;
            }
            let workspace = &chat.workspace;
            let Some(tab) = self.chat_index(workspace, id) else {
                continue;
            };
            let tabs = &self.benches[workspace];
            let key = ThreadKey::Chat(id);
            let title = if matches!(tabs.list[tab], Tab::Chat) {
                self.chat_panes
                    .get(workspace)
                    .and_then(Chat::title)
                    .unwrap_or_else(|| tabs.title(tab))
            } else {
                tabs.title(tab)
            };
            rows.push(Thread {
                workspace: workspace.clone(),
                tab,
                key,
                agent: chat.snapshot.provider,
                title,
                status: chat.status(),
                unread: chat.unseen || self.inbox.marked_unread.contains(&key),
                quiet_since: Some(chat.changed),
            });
        }
    }

    pub(crate) fn visit_chat_thread(&mut self, workspace: PathBuf, chat: Uuid) {
        if self.chat_index(&workspace, chat).is_none() {
            return;
        }
        if self.workspace.as_ref() != Some(&workspace) {
            self.visit_activity(workspace.clone(), None);
        }
        if self.workspace.as_ref() != Some(&workspace) || self.explorer.is_none() {
            return;
        }
        let Some(at) = self.chat_index(&workspace, chat) else {
            return;
        };
        self.page = Page::Workbench;
        let Some(tabs) = self.benches.get_mut(&workspace) else {
            return;
        };
        tabs.focus(at);
        if matches!(tabs.front(), Some(Tab::Chat)) {
            if let Some(pane) = self.chat_panes.get_mut(&workspace) {
                pane.focus_after_resume();
            }
        } else {
            self.conversations
                .entry(chat)
                .or_insert_with(|| Chat::of(chat))
                .focus_after_resume();
        }
        self.inbox.native.read(chat);
        self.inbox.keep_opened(ThreadKey::Chat(chat));
    }
}
