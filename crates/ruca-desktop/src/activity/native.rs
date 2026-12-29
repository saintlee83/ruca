//! Activity tracks only conversations backed by a live workspace tab.
//! Titles come from that tab, never from a profile-wide transcript scan.
use super::{Desktop, Tab, Thread, ThreadKey};
use crate::{Page, chat::Chat, job::Job, tabs::Tabs};
use eframe::egui::Context;
use ruca_sessions::{Uuid, chat::activity::Snapshot};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[cfg(test)]
mod tests;
mod window_title;

/// What was read, and the chats that could not be.
type Read = (Vec<(Uuid, PathBuf, Snapshot)>, Vec<Uuid>);

#[derive(Default)]
pub(super) struct Feed {
    rows: HashMap<Uuid, Cached>,
    job: Option<Job<Read>>,
    requested: BTreeMap<Uuid, PathBuf>,
    last: Option<Instant>,
    started: Started,
    read_through: HashMap<Uuid, u64>,
    /// As [`super::Inbox::chats_read`] of the run before, until the chat is first looked at, and of
    /// a chat that cannot be found any more.
    pub(super) before: BTreeMap<Uuid, Option<u64>>,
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
    /// Of what was so before the window came, when its turn was written.
    changed_ms: u64,
}

impl Cached {
    fn working(&self) -> bool {
        matches!(self.snapshot.state.as_str(), "queued" | "running")
    }

    /// When it ended, or else began to work or to ask.
    fn at(&self) -> u64 {
        let ended = self.snapshot.finished_ms.filter(|_| !self.working());
        ended.unwrap_or(self.changed_ms)
    }

    /// The last turn that was read in it.
    fn through(&self) -> u64 {
        // Turns are numbered over all chats, so there may be none with the number before.
        let waits = self.unseen || self.working();
        let turn = self.snapshot.turn.unwrap_or(0);
        turn.saturating_sub(u64::from(waits))
    }

    fn status(&self) -> &'static str {
        if self.snapshot.asking {
            "Needs attention"
        } else if self.working() {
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
    /// The result a row shows, if the chat has one.
    pub(super) fn result(&self, id: Uuid) -> Option<String> {
        self.rows.get(&id)?.snapshot.result()
    }

    pub(super) fn read(&mut self, id: Uuid) {
        self.read_through.insert(id, now_ms());
        if let Some(chat) = self.rows.get_mut(&id) {
            chat.unseen = false;
        }
    }

    /// The same from its row alone: what ended since that was read, and is not shown, stays unread.
    pub(super) fn read_shown(&mut self, id: Uuid) {
        let Some(chat) = self.rows.get_mut(&id) else {
            return self.read(id);
        };
        chat.unseen = false;
        let through = self.read_through.entry(id).or_default();
        *through = (*through).max(chat.snapshot.finished_ms.unwrap_or(0));
    }

    fn accept(&mut self, rows: Vec<(Uuid, PathBuf, Snapshot)>, current: Option<Uuid>) {
        let mut previous = std::mem::take(&mut self.rows);
        for (id, workspace, snapshot) in rows {
            let old = previous
                .remove(&id)
                .filter(|row| row.workspace == workspace);
            let mut next = match old {
                Some(mut old)
                    if old.snapshot.turn == snapshot.turn
                        && old.snapshot.state == snapshot.state
                        && old.snapshot.finished_ms == snapshot.finished_ms =>
                {
                    if old.snapshot.asking != snapshot.asking {
                        old.changed_ms = now_ms();
                    }
                    // Learning a provider thread ID is not a new answer.
                    old.snapshot = snapshot;
                    old
                }
                old => {
                    let now = now_ms();
                    let created = snapshot.created_ms.filter(|_| old.is_none());
                    // A fast first turn can go straight from empty to complete.
                    // A promoted draft may even finish before its first poll.
                    let new_result = match self.before.remove(&id) {
                        Some(read) => snapshot.turn > read,
                        None => {
                            old.is_some()
                                || snapshot
                                    .finished_ms
                                    .is_some_and(|time| time >= self.started.0)
                        }
                    };
                    // One read later than now was read before the clock was set back.
                    let already_seen = snapshot
                        .finished_ms
                        .zip(self.read_through.get(&id))
                        .is_some_and(|(time, seen)| time <= *seen && *seen <= now);
                    Cached {
                        workspace,
                        unseen: snapshot.turn.is_some()
                            && new_result
                            && !already_seen
                            && !matches!(snapshot.state.as_str(), "queued" | "running"),
                        snapshot,
                        changed: Instant::now(),
                        changed_ms: created.unwrap_or(now),
                    }
                }
            };
            if current == Some(id) {
                next.unseen = false;
            }
            self.rows.insert(id, next);
        }
        // One that cannot be found for now, as its folder is not there, may come back.
        let gone = previous
            .into_iter()
            .map(|(id, chat)| (id, Some(chat.through())));
        self.before.extend(gone);
    }
}

impl super::Inbox {
    fn chat_unread(&self, id: Uuid, chat: &Cached) -> bool {
        chat.snapshot.turn.is_some()
            && (chat.unseen
                || chat.snapshot.asking
                || self.marked_unread.contains(&ThreadKey::Chat(id)))
    }

    /// The last turn that was read in each open chat, for the next start of Ruca. One the user
    /// marked unread has none.
    pub(crate) fn chats_read(&self) -> BTreeMap<Uuid, Option<u64>> {
        let mut read = self.native.before.clone();
        read.extend(
            self.native
                .rows
                .iter()
                .map(|(id, chat)| (*id, Some(chat.through()))),
        );
        for (id, through) in &mut read {
            if self.marked_unread.contains(&ThreadKey::Chat(*id)) {
                *through = None;
            }
        }
        read
    }

    /// The status word of a workspace's open conversation, and whether it is unread.
    pub(crate) fn chat(&self, workspace: &Path, id: Uuid) -> Option<(&'static str, bool)> {
        let chat = self.native.rows.get(&id)?;
        (chat.workspace == workspace).then(|| (chat.status(), self.chat_unread(id, chat)))
    }
}

#[cfg(test)]
thread_local! {
    static LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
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

    pub(crate) fn chat_index(&self, workspace: &Path, chat: Uuid) -> Option<usize> {
        #[cfg(test)]
        LOOKUPS.set(LOOKUPS.get() + 1);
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

    /// The conversation of each chat tab, with its workspace and its pane once it was shown.
    fn open_chats(&self) -> impl Iterator<Item = (Uuid, &PathBuf, Option<&Chat>)> {
        self.benches
            .iter()
            .flat_map(move |(workspace, tabs)| self.chats_of(workspace, tabs))
    }

    fn chats_of<'a>(
        &'a self,
        workspace: &'a PathBuf,
        tabs: &'a Tabs,
    ) -> impl Iterator<Item = (Uuid, &'a PathBuf, Option<&'a Chat>)> {
        tabs.list.iter().filter_map(move |tab| {
            let pane = match tab {
                Tab::Conversation(id, _) => self.conversations.get(id),
                Tab::Chat => self.chat_panes.get(workspace),
                _ => None,
            };
            let id = match tab {
                Tab::Conversation(id, _) => Some(*id),
                _ => pane.and_then(Chat::conversation),
            };
            Some((id?, workspace, pane))
        })
    }

    /// The open chats of the workspaces that are not asleep, without those sending a message.
    pub(crate) fn idle_open_chats(&self) -> HashSet<Uuid> {
        let sending: HashSet<_> = self
            .open_chats()
            .filter(|(.., pane)| pane.is_some_and(Chat::submitting))
            .map(|(id, ..)| id)
            .collect();
        self.open_chats()
            .filter(|(id, workspace, _)| !self.benches[*workspace].asleep && !sending.contains(id))
            .map(|(id, ..)| id)
            .collect()
    }

    pub(crate) fn poll_chat_activity(&mut self, ctx: &Context) {
        let targets: BTreeMap<_, _> = self
            .open_chats()
            .map(|(id, workspace, _)| (id, workspace.clone()))
            .collect();
        let front = self.current_chat_id();
        let active = front.filter(|_| ctx.input(|i| i.focused));
        // The chat in view knows of a new turn before the next slow poll would.
        let answering = self
            .open_chats()
            .any(|(id, _, pane)| Some(id) == front && pane.is_some_and(Chat::answering));
        // Where a turn ended. One that was stopped is told of nowhere else.
        let mut ended = vec![];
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
                && let Ok((rows, unreadable)) = result
            {
                for (id, path, snapshot) in &rows {
                    if feed.rows.get(id).is_some_and(Cached::working)
                        && !matches!(snapshot.state.as_str(), "queued" | "running")
                    {
                        ended.push(path.clone());
                    }
                    if let Some(tabs) = self.benches.get_mut(path) {
                        tabs.last_activity_at = tabs.last_activity_at.max(snapshot.finished_ms);
                    }
                }
                // One that cannot be read keeps its last state, and the others go on.
                let kept: Vec<_> = unreadable
                    .into_iter()
                    .filter_map(|id| Some((id, feed.rows.remove(&id)?)))
                    .collect();
                // The mark of the user's own holds in the chat in view as well.
                let marked = rows.iter().map(|(id, ..)| *id);
                let marked = marked.filter(|id| feed.before.get(id) == Some(&None));
                (self.inbox.marked_unread).extend(marked.map(ThreadKey::Chat));
                feed.accept(rows, active);
                feed.rows.extend(kept);
            }
        }
        for folder in ended {
            self.ended_in(&folder);
        }
        let feed = &mut self.inbox.native;
        let delay = if self.activity_view || answering || feed.rows.values().any(Cached::working) {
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
            let (mut rows, mut unreadable) = (Vec::new(), Vec::new());
            for (id, path) in targets {
                let Ok(owner) = path.canonicalize() else {
                    continue;
                };
                match chats.activity_snapshot(id, &owner) {
                    Ok(Some(snapshot)) => rows.push((id, path, snapshot)),
                    Ok(None) => {}
                    Err(_) => unreadable.push(id),
                }
            }
            Ok((rows, unreadable))
        }));
    }

    /// A legacy Chat tab and a dedicated tab can address the same conversation.
    /// Choose its visible owner once, and never borrow another workspace's row.
    fn open_native_rows<'a>(
        &'a self,
        scope: Option<&'a Path>,
    ) -> impl Iterator<Item = (Uuid, usize, &'a Cached)> + 'a {
        let rows = &self.inbox.native.rows;
        // Every card asks for its own workspace on every frame: only the tabs there are gone
        // through, not the chats of all workspaces.
        let mut ids: Vec<Uuid> = match scope {
            Some(path) => {
                let tabs = self.benches.get_key_value(path).into_iter();
                tabs.flat_map(|(workspace, tabs)| self.chats_of(workspace, tabs))
                    .map(|(id, ..)| id)
                    .collect()
            }
            None => rows.keys().copied().collect(),
        };
        ids.sort_unstable();
        ids.dedup();
        ids.into_iter().filter_map(move |id| {
            #[cfg(test)]
            LOOKUPS.set(LOOKUPS.get() + 1);
            let chat = rows.get(&id)?;
            if scope.is_some_and(|path| path != chat.workspace) {
                return None;
            }
            Some((id, self.chat_index(&chat.workspace, id)?, chat))
        })
    }

    /// The badge asks on every frame, so a chat's tab is only looked up when it is unread.
    pub(super) fn unread_chats(&self) -> usize {
        let rows = self.inbox.native.rows.iter();
        rows.filter(|(id, chat)| self.inbox.chat_unread(**id, chat))
            .filter(|(id, chat)| self.chat_index(&chat.workspace, **id).is_some())
            .count()
    }

    pub(crate) fn native_session_marks(&self, workspace: &Path) -> (bool, bool) {
        self.open_native_rows(Some(workspace)).fold(
            (false, false),
            |(working, unread), (id, _, chat)| {
                (
                    working || chat.working(),
                    unread || self.inbox.chat_unread(id, chat),
                )
            },
        )
    }

    pub(crate) fn native_threads<'a>(
        &'a self,
        scope: Option<&'a Path>,
    ) -> impl Iterator<Item = (Thread, bool)> + 'a {
        self.open_native_rows(scope).map(move |(id, tab, chat)| {
            let workspace = &chat.workspace;
            let tabs = &self.benches[workspace];
            let title = if matches!(tabs.list[tab], Tab::Chat) {
                self.chat_panes
                    .get(workspace)
                    .and_then(Chat::title)
                    .unwrap_or_else(|| tabs.title(tab))
            } else {
                tabs.title(tab)
            };
            let row = Thread {
                workspace: workspace.clone(),
                tab,
                key: ThreadKey::Chat(id),
                agent: chat.snapshot.provider,
                title,
                status: chat.status(),
                unread: self.inbox.chat_unread(id, chat),
                quiet_since: Some(chat.changed),
                at: Some(chat.at()),
            };
            (row, chat.snapshot.turn.is_some())
        })
    }

    pub(crate) fn native_terminal(
        &self,
        workspace: &Path,
        id: Uuid,
    ) -> Option<ruca_sessions::TerminalChat> {
        let row = self.inbox.native.rows.get(&id)?;
        let source = row.snapshot.terminal?;
        if row.workspace != workspace || source.chat() != id {
            return None;
        }
        let tab = self.chat_index(workspace, id)?;
        let pane = match self.benches[workspace].list[tab] {
            Tab::Chat => self.chat_panes.get(workspace),
            _ => self.conversations.get(&id),
        };
        if pane.is_some_and(Chat::submitting) {
            return None;
        }
        Some(source)
    }

    pub(crate) fn visit_chat_terminal(
        &mut self,
        ctx: &Context,
        workspace: PathBuf,
        source: ruca_sessions::TerminalChat,
    ) {
        if self.native_terminal(&workspace, source.chat()) != Some(source) {
            return;
        }
        if self.workspace.as_ref() != Some(&workspace) {
            self.visit_activity(workspace.clone(), None);
        }
        if self.workspace.as_ref() == Some(&workspace)
            && self.explorer.is_some()
            && let Some(tab) = self.chat_index(&workspace, source.chat())
        {
            self.page = Page::Workbench;
            self.continue_in_cli(ctx, workspace, tab, source);
        }
    }

    pub(crate) fn visit_chat_thread(&mut self, workspace: PathBuf, chat: Uuid) {
        let closed = (self.unopened_in(&workspace))
            .find(|row| row.key == ThreadKey::Chat(chat))
            .map(|row| row.title.clone());
        if closed.is_none() && self.chat_index(&workspace, chat).is_none() {
            return;
        }
        if self.workspace.as_ref() != Some(&workspace) {
            self.visit_activity(workspace.clone(), None);
        }
        if self.workspace.as_ref() != Some(&workspace) || self.explorer.is_none() {
            return;
        }
        // One at work or that asks gets a tab again.
        if let Some(title) = closed
            && self.chat_index(&workspace, chat).is_none()
        {
            let tabs = self.benches.entry(workspace.clone()).or_default();
            tabs.reveal(Tab::Conversation(chat, title));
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
