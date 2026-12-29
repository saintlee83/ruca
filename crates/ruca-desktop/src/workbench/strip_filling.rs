//! A workspace that is opened for the first time shows the strip it was left with at once. What
//! its terminals and files hold is read beside the frames, what is in view first.

use super::{Desktop, Tab};
use crate::{
    split::Split,
    tabs::Tabs,
    terminal::{
        Terminal,
        opening::{Found, Seat, reopen},
    },
    terminal_owners::Owners,
};
use eframe::egui;
use ruca_sessions::{State, Store, Uuid};
use ruca_workspace::reach;
use std::{
    collections::{BTreeMap, HashSet},
    io,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock, mpsc},
};

#[cfg(test)]
mod tests;

/// What a worker reads for the strip of one workspace.
pub(crate) struct Filling {
    rest: mpsc::Receiver<io::Result<Rest>>,
    /// Set by the next frame, which takes in all that was read before it.
    window: Arc<OnceLock<egui::Context>>,
    began_ms: u64,
    /// No strip was saved: without a session it gets a shell.
    first: bool,
    /// The user came here to go on with a workspace that sleeps.
    wake: bool,
}

/// What comes after all terminals of the strip.
#[derive(Default)]
struct Rest {
    /// The workspace that has a session from now on, for those that do not tell it themselves.
    owned: BTreeMap<Uuid, String>,
    /// The sessions that run here and were started elsewhere, in the order they were started.
    more: Vec<Terminal>,
    unread: Option<(Uuid, io::Error)>,
}

/// Lists the sessions first: that looks at the folder of every session there ever was.
fn read(
    sessions: &Store,
    owners: &Owners,
    workspace: &Path,
    rows: usize,
    tabs: Vec<Vec<Seat>>,
    wake: impl Fn(),
) -> io::Result<Rest> {
    let mut rest = Rest::default();
    // The window can wait for this.
    reach::be_quick(crate::reach::LIMIT);
    let known = owners.restore(sessions, workspace, &mut rest.owned)?;
    let here = reach::real(workspace)?;
    let ended = known.iter().filter(|s| s.state != State::Running);
    let mut ended: HashSet<_> = ended.map(|s| s.id).collect();
    let mut running = crate::running_sessions(known);
    for seats in tabs {
        // One chat of a split comes back.
        let mut chat = false;
        for seat in seats {
            let restored = running.iter().position(|id| *id == seat.id);
            let found = if restored.is_none() && !ended.remove(&seat.id) {
                Found::Gone
            } else {
                let place = (seat.chat && !chat).then_some(here.as_path());
                match reopen(sessions, seat.id, rows, restored.is_some(), place) {
                    Ok(terminal) => {
                        chat |= terminal.chat_visible();
                        Found::Here(Box::new(terminal))
                    }
                    Err(e) => Found::Unreadable(e),
                }
            };
            if let Some(at) = restored {
                running.remove(at);
            }
            // Its tab can have been closed meanwhile.
            let _ = seat.found.send(found);
            wake();
        }
    }
    for id in running {
        let attached = sessions.open(id).and_then(|session| {
            // A pane that was just closed does not come back while its program ends.
            (!session.stop_requested()?)
                .then(|| Terminal::attach_with_scrollback(session, rows))
                .transpose()
        });
        match attached {
            Ok(terminal) => rest.more.extend(terminal),
            Err(e) => rest.unread = Some((id, e)),
        }
    }
    Ok(rest)
}

fn unread(id: Uuid, error: &io::Error) -> String {
    format!(
        "Terminal session {id} could not be reopened: {error}. Nothing of it was changed. If it still runs, attach it from Session history in the + menu."
    )
}

/// The tabs in view first.
fn in_order(strip: &Tabs) -> Vec<usize> {
    let groups = strip.group_fronts().map(|(a, b)| [a, b]);
    let seen = [Some(strip.front), strip.beside()];
    let seen = seen.into_iter().flatten();
    let mut order: Vec<_> = seen.chain(groups.into_iter().flatten()).collect();
    order.extend(0..strip.list.len());
    let mut had = HashSet::new();
    order.retain(|index| had.insert(*index));
    order
}

impl Desktop {
    /// Has a worker read the terminals that `strip` has places for. `owners` are those from before
    /// it was opened.
    pub(crate) fn fill_strip(
        &mut self,
        workspace: &Path,
        strip: &mut Tabs,
        owners: Owners,
        first: bool,
    ) {
        let order = in_order(strip);
        let mut tabs = vec![];
        for index in order {
            if let Some(Tab::Terminal(split)) = strip.list.get_mut(index) {
                let panes = split.leaves_mut().into_iter();
                tabs.push(panes.filter_map(Terminal::seat).collect());
            }
        }
        let window = Arc::new(OnceLock::<egui::Context>::new());
        let (tx, rest) = mpsc::channel();
        let filling = Filling {
            rest,
            window: window.clone(),
            began_ms: crate::sidebar::now_ms(),
            first,
            wake: false,
        };
        self.fillings.insert(workspace.to_owned(), filling);
        let (sessions, workspace) = (self.sessions.clone(), workspace.to_owned());
        let rows = self.settings.scrollback_rows;
        std::thread::spawn(move || {
            let wake = || {
                if let Some(ctx) = window.get() {
                    ctx.request_repaint();
                }
            };
            let rest = read(&sessions, &owners, &workspace, rows, tabs, wake);
            let _ = tx.send(rest);
            wake();
        });
    }

    /// Takes in what the workers have read.
    pub(crate) fn fill_strips(&mut self, ctx: &egui::Context) {
        if let Some(explorer) = &mut self.explorer {
            explorer.poll_expected(ctx);
        }
        for workspace in self.fillings.keys().cloned().collect::<Vec<_>>() {
            let filling = &self.fillings[&workspace];
            let _ = filling.window.set(ctx.clone());
            let wake = filling.wake;
            // All that it read comes before the rest.
            let rest = match filling.rest.try_recv() {
                Err(mpsc::TryRecvError::Empty) => None,
                rest => Some(rest.unwrap_or_else(|_| Err(stopped()))),
            };
            self.take_terminals(&workspace);
            if let Some(rest) = rest
                && let Err(e) = self.finish_strip(&workspace, rest)
            {
                self.error = Some(e.to_string());
            } else if wake
                && !self.fillings.contains_key(&workspace)
                && self.workspace.as_ref() == Some(&workspace)
            {
                self.wake_workspace(ctx);
            }
        }
    }

    /// Waits for all that is still read for a strip, before something is decided by it.
    pub(crate) fn fill_now(&mut self, workspace: &Path) -> io::Result<()> {
        let Some(filling) = self.fillings.get(workspace) else {
            return Ok(());
        };
        let rest = filling.rest.recv().unwrap_or_else(|_| Err(stopped()));
        self.take_terminals(workspace);
        self.finish_strip(workspace, rest)
    }

    pub(crate) fn fill_all_now(&mut self) {
        for workspace in self.fillings.keys().cloned().collect::<Vec<_>>() {
            if let Err(e) = self.fill_now(&workspace) {
                self.error = Some(e.to_string());
            }
        }
    }

    /// The same for some tabs of the strip. Returns the keys they have then, if they are still
    /// there: a split has another one without its first pane.
    pub(crate) fn fill_tabs(&mut self, workspace: &Path, keys: Vec<String>) -> Vec<String> {
        let panes = |key: String| {
            let tabs = self.benches.get(workspace);
            let tab = tabs.and_then(|tabs| tabs.list.get(tabs.index_of(&key)?));
            let ids: Vec<_> = match tab {
                Some(Tab::Terminal(split)) => split.leaves().iter().map(|t| t.id()).collect(),
                _ => vec![],
            };
            (key, ids)
        };
        let wanted: Vec<_> = keys.into_iter().map(panes).collect();
        if let Err(e) = self.fill_now(workspace) {
            self.error = Some(e.to_string());
        }
        let Some(tabs) = self.benches.get(workspace) else {
            return vec![];
        };
        let now = |(key, ids): (String, Vec<Uuid>)| {
            let mut list = tabs.list.iter();
            let same = |tab: &&Tab| tab.key() == key || ids.iter().any(|id| tab.has_session(*id));
            list.find(same).map(Tab::key)
        };
        wanted.into_iter().filter_map(now).collect()
    }

    fn take_terminals(&mut self, workspace: &Path) {
        let Some(tabs) = self.benches.get_mut(workspace) else {
            return;
        };
        let mut missing = vec![];
        let mut came = false;
        for split in tabs.terminals_mut() {
            for terminal in split.leaves_mut() {
                if terminal.arrive(false) {
                    terminal.unseen |= self.unopened.hand_over(terminal.id());
                    came = true;
                    continue;
                }
                if let Some(why) = terminal.missing() {
                    missing.push((terminal.id(), why));
                }
            }
        }
        for (id, why) in missing {
            if let Some(index) = tabs.list.iter().position(|tab| tab.has_session(id)) {
                let gone = tabs.remove_pane(index, id);
                // The keyboard was on its way to it, or there.
                let had = gone.is_some_and(|t| t.grabs_focus() || t.focused);
                if had && index == tabs.front {
                    tabs.focus_terminal();
                }
            }
            // The other panes come back without it.
            if let Some(e) = why {
                self.error = Some(unread(id, &e));
            }
        }
        if came {
            self.look_at_terminals();
        }
    }

    /// Those that came say at once what their agents do, as the card just did, and not only at the
    /// next look of every second.
    fn look_at_terminals(&mut self) {
        let due = self
            .polled_at
            .checked_sub(std::time::Duration::from_secs(1));
        self.polled_at = due.unwrap_or(self.polled_at);
    }

    /// On an error the places stay, and the next visit tries again.
    fn finish_strip(&mut self, workspace: &Path, rest: io::Result<Rest>) -> io::Result<()> {
        let Some(filling) = self.fillings.remove(workspace) else {
            return Ok(());
        };
        if !self.benches.contains_key(workspace) {
            // Let go of meanwhile.
            return Ok(());
        }
        let rest = rest?;
        self.legacy_pane_owners.extend(rest.owned);
        if let Some((id, e)) = rest.unread {
            self.error = Some(unread(id, &e));
        }
        if !rest.more.is_empty() {
            self.look_at_terminals();
        }
        let launching = !self.session_starts.is_empty();
        for mut terminal in rest.more {
            let id = terminal.id();
            let shown = self.benches.values().flat_map(|tabs| &tabs.list);
            // One that is started here right now gets its tab by its launch.
            if { shown }.any(|tab| tab.has_session(id))
                || launching && terminal.created_ms >= filling.began_ms
            {
                continue;
            }
            terminal.name = self.saved.pane_names.get(&id).cloned();
            terminal.unseen |= self.unopened.hand_over(id);
            terminal.defer_focus();
            let tabs = self.benches.entry(workspace.to_owned()).or_default();
            tabs.list.push(Tab::Terminal(Split::Leaf(terminal)));
            tabs.asleep = false;
            if tabs.list.len() == 1 {
                tabs.focus_terminal();
            }
        }
        let shell = filling.first && !self.save_locked && !self.opening_terminal(workspace);
        if let Some(tabs) = self.benches.get_mut(workspace) {
            for pane in { tabs.terminals_mut() }.flat_map(Split::leaves_mut) {
                // The setting can be another one since the worker began.
                pane.set_scrollback_rows(self.settings.scrollback_rows);
            }
            tabs.settle_groups();
            tabs.initial_shell |= shell && tabs.list.is_empty();
        }
        Ok(())
    }

    /// Whether it is not known yet if a workspace without a saved strip gets its first shell.
    pub(crate) fn fills_first(&self, workspace: &Path) -> bool {
        self.fillings.get(workspace).is_some_and(|f| f.first)
    }

    /// Whether the strip is still read. A workspace that sleeps then wakes after that.
    pub(crate) fn wakes_later(&mut self, workspace: &PathBuf) -> bool {
        let filling = self.fillings.get_mut(workspace);
        filling.map(|filling| filling.wake = true).is_some()
    }
}

fn stopped() -> io::Error {
    io::Error::other("Reading the terminals stopped unexpectedly. Open the workspace again.")
}
