//! What goes on where this window has no tab: in the terminals of the workspaces that were not
//! opened since the start, and in the chats whose tab is closed. A worker reads it. It starts and
//! wakes nothing, and looks at no workspace's own disk.
use super::{Desktop, ThreadKey};
use crate::{
    job::Job,
    status_bar,
    terminal::{LAPSE, WORKING},
    terminal_owners::Owners,
};
use eframe::egui::Context;
use ruca_sessions::{
    Info, State, Store, Uuid, agent_report,
    chat::activity::BusyChat,
    listen::{Listener, Word},
};
use ruca_workspace::simplified_path;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[cfg(test)]
mod tests;

/// How often it is seen whether a file changed.
const EVERY: Duration = Duration::from_secs(3);
/// How long a worker waits for a change before the window hands it the state of its tabs again.
/// As often what is at work is read without one: a process can be killed and write nothing.
const AGAIN: Duration = Duration::from_secs(30);
/// The run before may not have told of what came as late as this before its last save.
const LATE: Duration = Duration::from_secs(15);

const ASKS: &str = "Needs attention";

#[derive(Clone, PartialEq)]
pub(crate) struct Row {
    pub key: ThreadKey,
    /// None for a shell in which no agent runs.
    pub agent: Option<&'static str>,
    pub title: String,
    pub status: &'static str,
    /// When that began.
    pub at: u64,
    /// The same of a terminal, by the clock that clearing a row goes by.
    pub changed: Option<Instant>,
    /// What came since the last look, and whether it is a question.
    news: Option<bool>,
}

type Rows = HashMap<PathBuf, Vec<Row>>;
/// A file's time and size.
type Stamp = Option<(SystemTime, u64)>;

struct Heard {
    info: Info,
    place: PathBuf,
    stamp: [Stamp; 3],
    looked: Option<Instant>,
    listener: Listener,
    /// An automation's run, which has notices of its own.
    run: bool,
    row: Row,
}

impl Heard {
    /// Reads the session, unless nothing was written since. False when it is gone.
    fn read(&mut self, sessions: &Store, hooks: bool) -> bool {
        // Before the look, so that what comes during it is seen at the next one.
        let stamp = sessions.session_stamp(self.info.id);
        if self.stamp != stamp || self.looked.is_none_or(|at| at.elapsed() >= AGAIN) {
            let read = sessions.open(self.info.id).and_then(|session| {
                self.info = session.info()?;
                if self.info.state == State::Running {
                    self.listener.listen(&session, &self.info.title, hooks)?;
                }
                Ok(())
            });
            self.looked = Some(Instant::now());
            if read.is_err() {
                // Of one that cannot be read nobody knows that it runs. Later it may be known.
                self.info.state = State::Lost;
            } else {
                self.stamp = stamp;
            }
        } else if let Some(word) = &mut self.listener.word {
            word.news = false;
        }
        self.tell();
        !matches!(
            self.info.state,
            State::Exited | State::Stopped | State::Failed
        )
    }

    fn tell(&mut self) {
        let word = self.listener.word;
        let quiet = self.listener.printed.map(|at| at.elapsed());
        let status = match word {
            Some(Word {
                state: agent_report::State::Waiting,
                ..
            }) => ASKS,
            Some(word) if word.state == agent_report::State::Working => {
                let since = Duration::from_millis(crate::sidebar::now_ms().abs_diff(word.at_ms));
                let quiet = quiet.map_or(since, |quiet| quiet.min(since));
                if word.lapses && quiet >= LAPSE {
                    "Idle"
                } else {
                    "Working"
                }
            }
            None if quiet.is_some_and(|quiet| quiet < WORKING) => "Working",
            _ => "Idle",
        };
        let row = &mut self.row;
        let first = row.changed.is_none();
        let fresh = word.filter(|word| word.news && !self.run);
        row.news = fresh.and_then(|word| match word.state {
            agent_report::State::Waiting => (row.status != ASKS).then_some(true),
            agent_report::State::Done => Some(false),
            _ => None,
        });
        if first || row.status != status || row.news.is_some() {
            row.changed = Some(Instant::now());
            row.at = match word {
                Some(word) => word.at_ms,
                None if first => self.info.created_ms,
                None => crate::sidebar::now_ms(),
            };
        }
        row.status = status;
        row.agent = self.listener.agent;
        let title = self.listener.title();
        row.title = if title.is_empty() {
            self.info.title.clone()
        } else {
            title.to_owned()
        };
    }
}

/// What the worker knows, which goes from one look to the next.
#[derive(Default)]
struct Look {
    terminals: HashMap<Uuid, Heard>,
    chats: Vec<BusyChat>,
    chats_stamp: Option<[Stamp; 2]>,
    chats_read: Option<Instant>,
    /// What the sessions were listed for: their folder and the workspaces with tabs.
    listed: Option<(Stamp, HashSet<PathBuf>)>,
    rows: Rows,
}

impl Look {
    /// Whether something is new.
    fn look(
        &mut self,
        sessions: &Store,
        owners: &Owners,
        opened: &HashSet<PathBuf>,
        hooks: bool,
    ) -> bool {
        let listed = (sessions.sessions_stamp(), opened.clone());
        if self.listed.as_ref() != Some(&listed) && self.list(sessions, owners, opened).is_ok() {
            self.listed = Some(listed);
        }
        self.terminals
            .retain(|_, heard| heard.read(sessions, hooks));
        let stamp = sessions.chats_stamp();
        let old = self.chats_read.is_none_or(|at| at.elapsed() >= AGAIN);
        if self.chats_stamp != Some(stamp) || old && !self.chats.is_empty() {
            match sessions.busy_chats() {
                Ok(chats) => {
                    self.chats = chats;
                    self.chats_stamp = Some(stamp);
                    self.chats_read = Some(Instant::now());
                }
                // They stay for a while when they cannot be read, as long as they may still be so.
                Err(_) if old => self.chats.clear(),
                Err(_) => {}
            }
        }
        let mut rows = Rows::new();
        let mut running: Vec<_> = (self.terminals.values())
            .filter(|heard| heard.info.state == State::Running)
            .collect();
        running.sort_by_key(|heard| (heard.info.created_ms, heard.info.id));
        for heard in running {
            let place = rows.entry(heard.place.clone()).or_default();
            place.push(heard.row.clone());
        }
        for busy in &self.chats {
            let place = simplified_path(&busy.chat.cwd).to_owned();
            rows.entry(place).or_default().push(Row {
                key: ThreadKey::Chat(busy.chat.id),
                agent: Some(busy.agent),
                title: (busy.chat.title.as_deref()).map_or_else(
                    || "Chat".to_owned(),
                    |title| title.split_whitespace().collect::<Vec<_>>().join(" "),
                ),
                status: if busy.asked_ms.is_some() {
                    ASKS
                } else {
                    "Working"
                },
                at: busy.asked_ms.unwrap_or(busy.sent_ms),
                changed: None,
                news: None,
            });
        }
        let changed = self.rows != rows;
        self.rows = rows;
        changed
    }

    fn list(
        &mut self,
        sessions: &Store,
        owners: &Owners,
        opened: &HashSet<PathBuf>,
    ) -> std::io::Result<()> {
        let mut found = HashSet::new();
        for (info, recorded) in sessions.list_for_desktop(|_| false)? {
            if !matches!(info.state, State::Starting | State::Running) {
                continue;
            }
            let place = owners.owner(&info, recorded.as_deref());
            let place = simplified_path(place.unwrap_or(&info.cwd)).to_owned();
            if opened.contains(&place) {
                continue;
            }
            found.insert(info.id);
            if let Some(heard) = self.terminals.get_mut(&info.id) {
                heard.place = place;
                continue;
            }
            // A turn of a chat is no terminal.
            let terminal = sessions.open(info.id).and_then(|s| s.is_terminal());
            if !terminal.unwrap_or(false) {
                continue;
            }
            let run = sessions.chats_stamp()[0].is_some()
                && (sessions.chats())
                    .and_then(|chats| chats.is_run_terminal(info.id))
                    .unwrap_or(false);
            let row = Row {
                key: ThreadKey::Terminal(info.id),
                agent: None,
                title: String::new(),
                status: "Idle",
                at: 0,
                changed: None,
                news: None,
            };
            let heard = Heard {
                info,
                place,
                stamp: [None; 3],
                looked: None,
                listener: Listener::default(),
                run,
                row,
            };
            self.terminals.insert(heard.info.id, heard);
        }
        self.terminals.retain(|id, _| found.contains(id));
        Ok(())
    }
}

/// What waited at the start and was not told of so far.
struct Waited {
    workspace: PathBuf,
    key: ThreadKey,
    title: String,
}

pub(crate) struct Unopened {
    /// Tests look only where they are about this.
    pub(crate) on: bool,
    job: Option<Job<Look>>,
    began: Option<Instant>,
    look: Look,
    /// When the run before saved its state last: it told of what waited then.
    before: Option<SystemTime>,
    first: bool,
    waited: Vec<Waited>,
    /// The terminals with something the user has not seen.
    unseen: HashSet<Uuid>,
}

impl Unopened {
    /// Made before this run saves its own state in the profile.
    pub(crate) fn new(profile: &Path) -> Self {
        let state = profile.join(crate::state::FILE).symlink_metadata();
        Self {
            on: !cfg!(test),
            job: None,
            began: None,
            look: Look::default(),
            before: state.and_then(|meta| meta.modified()).ok(),
            first: true,
            waited: vec![],
            unseen: HashSet::new(),
        }
    }

    /// Whether a tab that comes for this terminal has something unread, which it knows from then.
    pub(crate) fn hand_over(&mut self, terminal: Uuid) -> bool {
        self.unseen.remove(&terminal)
    }

    pub(super) fn read(&mut self, keys: &HashSet<ThreadKey>) {
        self.unseen
            .retain(|id| !keys.contains(&ThreadKey::Terminal(*id)));
    }
}

impl Desktop {
    /// The rows of this workspace that no tab of the window has. One that is asleep has none.
    pub(crate) fn unopened_in(&self, workspace: &Path) -> impl Iterator<Item = &Row> {
        let rows = self.unopened.look.rows.get(simplified_path(workspace));
        let rows = rows.filter(|_| !self.asleep(workspace));
        let tabs = self.benches.get(workspace);
        // Until the strip is read, its terminals only have their places.
        let reads = tabs.is_none() || self.fillings.contains_key(workspace);
        let has = move |id| {
            let tabs = tabs.into_iter().flat_map(|tabs| tabs.terminals());
            let mut panes = tabs.flat_map(|split| split.leaves());
            panes.any(|pane| pane.id() == id && !pane.is_opening())
        };
        let workspace = workspace.to_owned();
        rows.into_iter().flatten().filter(move |row| match row.key {
            ThreadKey::Terminal(id) => reads && !has(id),
            ThreadKey::Chat(id) => self.chat_index(&workspace, id).is_none(),
        })
    }

    /// The agents among them in all listed workspaces, which an archived one is not.
    pub(crate) fn unopened_agents(&self) -> impl Iterator<Item = (&Path, &'static str, &Row)> {
        let places = self.unopened.look.rows.iter();
        places
            .filter(|(_, rows)| rows.iter().any(|row| row.agent.is_some()))
            .filter_map(|(place, _)| Some(self.listed_owner(place)?.1.path.as_path()))
            .flat_map(|path| {
                self.unopened_in(path)
                    .filter_map(move |row| Some((path, row.agent?, row)))
            })
    }

    /// The row's title, its state and whether it is unread.
    pub(crate) fn unopened_words(&self, row: &Row) -> (String, &'static str, bool) {
        let marked = self.inbox.marked_unread.contains(&row.key);
        match row.key {
            ThreadKey::Terminal(id) => {
                let unseen = self.unopened.unseen.contains(&id);
                let named = self.saved.pane_names.get(&id);
                let status = match row.status {
                    "Idle" if unseen => "Done",
                    status => status,
                };
                (
                    named.unwrap_or(&row.title).clone(),
                    status,
                    unseen || marked,
                )
            }
            ThreadKey::Chat(_) => (row.title.clone(), row.status, row.status == ASKS || marked),
        }
    }

    pub(crate) fn poll_unopened(&mut self, ctx: &Context) {
        if !self.unopened.on {
            return;
        }
        if let Some(result) = self.unopened.job.as_ref().and_then(Job::poll) {
            self.unopened.job = None;
            // Without one the worker died, and the next begins anew.
            self.unopened.look = result.unwrap_or_default();
            self.take_unopened(ctx);
        }
        self.tell_waiting(ctx);
        if self.unopened.job.is_some() {
            return;
        }
        let since = self.unopened.began.map(|at| at.elapsed());
        if let Some(wait) = since.and_then(|since| EVERY.checked_sub(since))
            && !wait.is_zero()
        {
            ctx.request_repaint_after(wait);
            return;
        }
        self.unopened.began = Some(Instant::now());
        let mut look = std::mem::take(&mut self.unopened.look);
        // What is drawn meanwhile.
        self.unopened.look.rows = look.rows.clone();
        let opened = self.benches.keys();
        let opened: HashSet<_> = opened
            .filter(|path| !self.unopened.first && !self.fillings.contains_key(*path))
            .map(|path| simplified_path(path).to_owned())
            .collect();
        let (sessions, owners) = (self.sessions.clone(), self.terminal_owners());
        let hooks = self.settings.agent_status_hooks;
        self.unopened.job = Some(Job::start(ctx, move || {
            let began = Instant::now();
            // It waits here, so that the window need not draw to find that nothing changed.
            while !look.look(&sessions, &owners, &opened, hooks)
                && !cfg!(test)
                && began.elapsed() < AGAIN
            {
                std::thread::sleep(EVERY);
            }
            Ok(look)
        }));
    }

    fn take_unopened(&mut self, ctx: &Context) {
        let mut asks = vec![];
        let mut news = vec![];
        let mut there = HashSet::new();
        for (workspace, rows) in &self.unopened.look.rows {
            for row in rows {
                if let ThreadKey::Terminal(id) = row.key {
                    there.insert(id);
                }
                if row.status == ASKS {
                    asks.push((workspace.clone(), row.clone()));
                }
            }
        }
        for (workspace, _, row) in self.unopened_agents() {
            if let (Some(urgent), ThreadKey::Terminal(id)) = (row.news, row.key) {
                news.push((workspace.to_owned(), id, self.unopened_words(row).0, urgent));
            }
        }
        self.unopened.unseen.retain(|id| there.contains(id));
        if std::mem::take(&mut self.unopened.first) {
            let new = |at: u64| {
                self.unopened.before.is_none_or(|before| {
                    before
                        .checked_sub(LATE)
                        .is_none_or(|told| UNIX_EPOCH + Duration::from_millis(at) >= told)
                })
            };
            let waited = asks.iter().filter(|(_, row)| new(row.at));
            self.unopened.waited = waited
                .map(|(workspace, row)| Waited {
                    workspace: workspace.clone(),
                    key: row.key,
                    title: self.unopened_words(row).0,
                })
                .collect();
            for (_, row) in &asks {
                if let ThreadKey::Terminal(id) = row.key {
                    self.unopened.unseen.insert(id);
                }
            }
        }
        let mut quiet = vec![];
        for (workspace, id, title, urgent) in news {
            self.unopened.unseen.insert(id);
            let s = &self.settings;
            let (wanted, said) = if urgent {
                (s.notify_needs_input, "needs your input.")
            } else {
                (s.notify_complete, "is waiting for you.")
            };
            if wanted && !self.muted(&workspace) {
                let place = workspace.file_name().unwrap_or(workspace.as_os_str());
                let (place, key) = (place.to_owned(), ThreadKey::Terminal(id));
                quiet.push((format!("{title} {said}"), place, workspace, key, urgent));
            }
        }
        self.announce(ctx, &quiet);
    }

    fn muted(&self, workspace: &Path) -> bool {
        let muted = |key| self.settings.muted_workspaces.iter().any(|m| m == key);
        workspace.to_str().is_some_and(muted)
    }

    /// Notifies once of all that waited for the user when Ruca started.
    fn tell_waiting(&mut self, ctx: &Context) {
        if self.unopened.waited.is_empty() {
            return;
        }
        // Which workspaces are archived, or of a hidden project, is not known before.
        let read = |project: &ruca_workspace::Project| {
            self.project.as_ref() == Some(project)
                || self.listings.contains_key(&project.path)
                || self.readings.silent(&project.path).is_some()
        };
        if !self.projects.iter().all(read) {
            return;
        }
        let waited = std::mem::take(&mut self.unopened.waited);
        let s = &self.settings;
        let seen = status_bar::foreground(ctx) && self.project_sidebar_visible();
        if !(s.notifications && s.notify_needs_input) || seen && s.notify_suppress_focused {
            return;
        }
        let rows = &self.unopened.look.rows;
        let still = |one: &Waited| {
            let mut rows = rows.get(&one.workspace).into_iter().flatten();
            let asks = rows.any(|row| row.key == one.key && row.status == ASKS);
            asks && self.listed_owner(&one.workspace).is_some()
                && !self.asleep(&one.workspace)
                && !self.muted(&one.workspace)
                && (s.notify_hidden || !self.in_hidden_project(&one.workspace))
                && match one.key {
                    ThreadKey::Chat(id) => s.bots.notifies(&self.sessions, id, "asking"),
                    ThreadKey::Terminal(_) => true,
                }
        };
        let waiting: Vec<_> = waited.into_iter().filter(still).collect();
        let (title, said, target) = match &waiting[..] {
            [] => return,
            [one] => {
                let place = one.workspace.file_name().unwrap_or_default();
                (
                    format!("Ruca · {}", place.to_string_lossy()),
                    format!("{} is waiting for you.", one.title),
                    Some((one.workspace.clone(), one.key)),
                )
            }
            all => {
                let said = format!("{} agents wait for you.", all.len());
                ("Ruca".to_owned(), said, None)
            }
        };
        crate::notify::send(ctx, &title, &said, &s.notify_sound, s.notify_volume, target);
    }
}
