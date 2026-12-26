//! Several bots of the sidebar at once: Orca's selection by Shift and Command or Ctrl clicks, the
//! menu for all of them, and what one or more bots are changed to away from the UI thread.
use super::{
    Ask, Desktop, Icon, Preferences,
    catalog::{self, Listed, Show},
    controls,
    delete::count,
};
use crate::{activity::ThreadKey, job::Job, sidebar::picked::Gesture, theme::Palette};
use eframe::egui::{self, EventFilter, Key, Modifiers, Response, RichText, Ui};
use ruca_sessions::{Uuid, chat::Chats};
use std::{collections::BTreeSet, io, time::Duration};

#[cfg(test)]
mod tests;

/// The rows picked. None of them outlives its place in the list: what a filter hides is let go.
#[derive(Default)]
pub(super) struct Several {
    picked: BTreeSet<Uuid>,
    /// Where a range starts: the row clicked last.
    anchor: Option<Uuid>,
    /// The row a plain click opened. As in Orca, it is one of those a Command or Ctrl click adds to.
    opened: Option<Uuid>,
    /// The row the keys went on to, focused once it is drawn again.
    focus: Option<Uuid>,
}

/// What a key on a row asks for.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Pressed {
    /// The row above or below is taken in as well.
    Extend(Uuid),
    Delete,
    Escape,
}

#[derive(Clone, Copy)]
pub(super) enum Change {
    Pause(bool),
    Read(bool),
}

/// The changes under way, and what each came to.
pub(super) type Changing = Job<Vec<(Change, io::Result<Vec<Changed>>)>>;

/// A bot to change, as the list showed it.
pub(super) struct Asked {
    id: Uuid,
    name: String,
    latest: u64,
    open: Vec<Uuid>,
    ended: Vec<ThreadKey>,
}

/// Why a bot could not be changed, if it could not.
type Changed = (Asked, Option<String>);

/// The row of a bot, wherever it stands: its menu and the keyboard stay with the bot.
pub(super) fn row_id(bot: Uuid) -> egui::Id {
    egui::Id::new(("bot-row", bot))
}

impl Several {
    pub(super) fn has(&self, bot: Uuid) -> bool {
        self.picked.contains(&bot)
    }

    /// The bots an action on this row is for, in the order of the list: every picked one, or only
    /// this one when it is not among them.
    pub(super) fn with(&self, bot: Uuid, shown: &[Uuid]) -> Vec<Uuid> {
        if self.has(bot) {
            shown.iter().copied().filter(|id| self.has(*id)).collect()
        } else {
            vec![bot]
        }
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Follows a click on a row, and drops what is not shown now.
    pub(super) fn follow(&mut self, shown: &[Uuid], clicked: Option<(Uuid, Gesture)>) {
        let at = |bot: Uuid| shown.iter().position(|id| *id == bot);
        self.picked.retain(|bot| at(*bot).is_some());
        self.opened = self.opened.filter(|bot| at(*bot).is_some());
        self.anchor = self.anchor.filter(|bot| at(*bot).is_some());
        let Some((bot, gesture)) = clicked else {
            return;
        };
        let Some(to) = at(bot) else {
            return;
        };
        let opened = self.opened.take();
        match gesture {
            Gesture::Plain => {
                self.picked.clear();
                self.opened = Some(bot);
            }
            Gesture::Toggle => {
                self.picked.extend(opened.filter(|opened| *opened != bot));
                if !self.picked.remove(&bot) {
                    self.picked.insert(bot);
                }
            }
            Gesture::Range => {
                let from = self.anchor.and_then(at).unwrap_or(to);
                let range = &shown[from.min(to)..=from.max(to)];
                self.picked = range.iter().copied().collect();
                // The next range starts where this one did.
                self.anchor = Some(shown[from]);
                return;
            }
        }
        self.anchor = Some(bot);
    }

    /// The keys of a row that has the focus, as in the file explorer: Shift and an arrow take in
    /// the next row, Delete asks about the picked ones, and Escape lets go of them. Enter and
    /// Space are clicks, with Command or Ctrl and Shift like them.
    pub(super) fn keys(
        &mut self,
        ui: &Ui,
        row: &Response,
        shown: &[Uuid],
        at: usize,
    ) -> Option<Pressed> {
        let bot = shown[at];
        if self.focus == Some(bot) {
            self.focus = None;
            row.request_focus();
        }
        let ctx = ui.ctx();
        if !row.has_focus()
            || egui::Popup::is_any_open(ctx)
            || ctx.memory(|m| m.top_modal_layer().is_some())
        {
            return None;
        }
        let ours = EventFilter {
            // Without Shift, they go on to what is above or below, such as a chat.
            vertical_arrows: ui.input(|i| i.modifiers.shift),
            escape: !self.picked.is_empty(),
            ..Default::default()
        };
        ctx.memory_mut(|m| m.set_focus_lock_filter(row.id, ours));
        let pressed = |m, key| ui.input_mut(|i| i.consume_key(m, key));
        if ours.escape && pressed(Modifiers::NONE, Key::Escape) {
            return Some(Pressed::Escape);
        }
        // With Shift the last one is Delete workspace's.
        let shift = ui.input(|i| i.modifiers.shift);
        if pressed(Modifiers::NONE, Key::Delete)
            || !shift && pressed(Modifiers::COMMAND, Key::Backspace)
        {
            return Some(Pressed::Delete);
        }
        let next = if pressed(Modifiers::SHIFT, Key::ArrowDown) {
            at + 1
        } else if pressed(Modifiers::SHIFT, Key::ArrowUp) {
            at.checked_sub(1)?
        } else {
            return None;
        };
        let next = *shown.get(next)?;
        if self.picked.is_empty() {
            self.anchor = Some(bot);
        }
        self.focus = Some(next);
        ctx.request_repaint();
        Some(Pressed::Extend(next))
    }
}

/// Orca's menu for several bots, in its order.
pub(super) fn menu(
    ui: &mut Ui,
    p: &Palette,
    picked: &[&Listed],
    prefs: &Preferences,
) -> Option<Ask> {
    let mut asked = None;
    let ids = |keep: &dyn Fn(&Listed) -> bool| -> Vec<Uuid> {
        let kept = picked.iter().filter(|row| keep(row));
        kept.map(|row| row.bot.id).collect()
    };
    let bots = |ids: &[Uuid]| count(ids.len() as u64, "bot", "bots");
    let mut item = |ui: &mut Ui, icon: Icon, label: String, ask: Ask| {
        if controls::menu_item(ui, icon, &label).clicked() {
            asked = Some(ask);
            ui.close();
        }
    };
    let (active, paused) = (ids(&|row| !row.bot.paused), ids(&|row| row.bot.paused));
    if !active.is_empty() {
        let label = format!("Pause {}", bots(&active));
        item(ui, Icon::named("Pause"), label, Ask::Pause(active, true));
    }
    if !paused.is_empty() {
        let label = format!("Resume {}", bots(&paused));
        item(ui, Icon::Play, label, Ask::Pause(paused, false));
    }
    ui.separator();
    let unread = ids(&|row| row.matches(Show::Unread));
    let read = ids(&Listed::has_ended);
    if !unread.is_empty() {
        let label = format!("Mark {} Read", unread.len());
        item(ui, Icon::BellOff, label, Ask::Read(unread, true));
    } else if !read.is_empty() {
        let label = format!("Mark {} Unread", read.len());
        item(ui, Icon::Bell, label, Ask::Read(read, false));
    }
    let loud = ids(&|row| !prefs.notifications(row.bot.id).muted);
    if loud.is_empty() {
        let label = "Unmute Notifications".to_owned();
        let icon = Icon::named("BellRing");
        item(ui, icon, label, Ask::Mute(ids(&|_| true), false));
    } else {
        let label = "Mute Notifications".to_owned();
        item(ui, Icon::named("BellMinus"), label, Ask::Mute(loud, true));
    }
    ui.separator();
    let all = ids(&|_| true);
    let label = RichText::new(format!("Delete {}…", bots(&all))).color(p.destructive);
    if ui
        .add(controls::menu_row(ui, Icon::Trash2, label))
        .clicked()
    {
        asked = Some(Ask::Delete(all));
        ui.close();
    }
    asked
}

impl Desktop {
    /// Pauses, resumes or marks these bots, one after another on a worker.
    pub(super) fn change_bots(&mut self, ctx: &egui::Context, change: Change, bots: Vec<Uuid>) {
        let rows = &self.bot_list.rows;
        let bots: Vec<_> = bots
            .into_iter()
            .map(|id| {
                let row = rows.iter().find(|row| row.bot.id == id);
                let ended = row.into_iter().flat_map(|row| &row.entries);
                let ended = ended.filter(|chat| catalog::ended(chat));
                Asked {
                    id,
                    name: row.map(|row| row.bot.role.name.clone()).unwrap_or_default(),
                    latest: row.and_then(Listed::latest).unwrap_or_default(),
                    open: row.map(Listed::open).unwrap_or_default(),
                    ended: ended.map(|chat| ThreadKey::Chat(chat.session_id)).collect(),
                }
            })
            .collect();
        self.change(ctx, change, move |chats| {
            let changed = |bot: Asked| {
                let changed = match change {
                    Change::Pause(paused) => chats.pause_bot(bot.id, paused),
                    Change::Read(true) => chats.mark_bot_read(bot.id, bot.latest, &bot.open),
                    Change::Read(false) => chats.mark_bot_unread(bot.id),
                };
                (bot, changed.err().map(|error| error.to_string()))
            };
            Ok(bots.into_iter().map(changed).collect())
        });
    }

    /// Marks results for the bots they belong to, as they were shown outside the list of bots.
    pub(crate) fn mark_results(
        &mut self,
        ctx: &egui::Context,
        shown: Vec<(Uuid, String)>,
        read: bool,
    ) {
        if !shown.is_empty() {
            self.change(ctx, Change::Read(read), move |chats| {
                chats.mark_results(&shown, read).map(|()| vec![])
            });
        }
    }

    fn change(
        &mut self,
        ctx: &egui::Context,
        change: Change,
        make: impl FnOnce(&Chats) -> io::Result<Vec<Changed>> + Send + 'static,
    ) {
        // Changes run in the order they were asked for, so that the later word wins.
        let earlier = self.bot_list.change.take();
        let store = self.sessions.clone();
        self.bot_list.change = Some(Job::start(ctx, move || {
            let mut all = match earlier.and_then(|job| job.settle(Duration::MAX)) {
                Some(Ok(all)) => all,
                Some(Err(error)) => vec![(change, Err(error))],
                None => vec![],
            };
            let changed = store.chats().and_then(|chats| make(&chats));
            all.push((change, changed));
            Ok(all)
        }));
    }

    /// Takes in what the changes came to. Waits for them for at most `limit`.
    pub(crate) fn follow_bot_change(&mut self, limit: Duration) {
        let job = self.bot_list.change.as_ref();
        let Some(ended) = job.and_then(|job| job.settle(limit)) else {
            return;
        };
        self.bot_list.change = None;
        self.bot_list.invalidate();
        let mut failed = vec![];
        match ended {
            Ok(all) => {
                for (change, ended) in all {
                    let error = self.changed_bots(change, ended).err();
                    failed.extend(error.map(|error| error.to_string()));
                }
            }
            Err(error) => failed.push(error.to_string()),
        }
        if !failed.is_empty() {
            self.error = Some(failed.join("\n"));
        }
    }

    fn changed_bots(&mut self, change: Change, ended: io::Result<Vec<Changed>>) -> io::Result<()> {
        let ended = ended?;
        let all = ended.len();
        let mut failed = vec![];
        for (bot, error) in ended {
            match (error, change) {
                (Some(error), _) if all > 1 => failed.push(format!("{}: {error}", bot.name)),
                (Some(error), _) => failed.push(error),
                (None, Change::Pause(paused)) => {
                    let mut rows = self.bot_list.rows.iter_mut();
                    if let Some(row) = rows.find(|row| row.bot.id == bot.id) {
                        row.bot.paused = paused;
                    }
                }
                // Activity and the Dock badge count the chats that are open here on their own.
                (None, Change::Read(true)) => self.mark_items(&bot.ended, true),
                (None, Change::Read(false)) => {}
            }
        }
        if failed.is_empty() {
            return Ok(());
        }
        let mut text = failed.join("\n");
        if all > 1 {
            let did = match change {
                Change::Pause(true) => "Paused",
                Change::Pause(false) => "Resumed",
                Change::Read(_) => "Marked",
            };
            text = format!("{did} {} of {all} bots.\n{text}", all - failed.len());
        }
        Err(io::Error::other(text))
    }
}
