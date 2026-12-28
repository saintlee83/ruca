//! Which comments of a pull request are in sight, and which are chosen to go to an agent in one
//! message. This lives in the window's memory by pull request, so that the page and the Checks
//! panel agree and a refresh keeps it.

use super::{actions::Request, conversation::Entry, marks::Marks};
use crate::{
    controls,
    issues::{
        comments::{self, Key},
        workspaces::Links,
    },
    toast,
};
use eframe::egui::{self, Ui};
use ruca_workspace::github::{
    pull_details::{Header, Revision},
    timeline::Event,
};
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashSet},
    path::Path,
    sync::{Arc, Mutex, PoisonError},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Who {
    #[default]
    All,
    Humans,
    Bots,
}

#[derive(Default)]
pub(super) struct Picks {
    who: Who,
    chosen: BTreeSet<Key>,
    /// The comments hidden on GitHub whose text is shown, by node ID.
    pub opened: HashSet<String>,
}

pub(super) fn picks(ctx: &egui::Context, path: &Path, rev: &Revision) -> Arc<Mutex<Picks>> {
    let id = egui::Id::new(("pr-picks", path, &rev.repo, rev.number));
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Arc<Mutex<Picks>>>(id).clone())
}

/// The chosen comments that a prompt quotes. They stay chosen until it went to an agent.
#[derive(Clone)]
pub(crate) struct Taken(Arc<Mutex<Picks>>, Vec<Key>);

impl Taken {
    pub(crate) fn done(self) {
        let mut picks = self.0.lock().unwrap();
        picks.chosen.retain(|key| !self.1.contains(key));
    }

    /// Lets them go for as long as what it returns is held.
    pub(crate) fn hold(self) -> Held {
        self.clone().done();
        Held(self)
    }
}

/// Comments on their way to an agent: nobody sends them a second time, and they are chosen again
/// when this is dropped without [`Held::done`].
pub(crate) struct Held(Taken);

impl Held {
    pub(crate) fn done(mut self) {
        self.0.1.clear();
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let Taken(picks, keys) = &mut self.0;
        let mut picks = picks.lock().unwrap_or_else(PoisonError::into_inner);
        picks.chosen.extend(keys.drain(..));
    }
}

impl Picks {
    /// A thread is shown whole if one of its comments is by those asked for.
    pub fn shows(&self, entry: &Entry) -> bool {
        match self.who {
            Who::All => true,
            Who::Humans => entry.all().any(|item| !comments::bot(item)),
            Who::Bots => entry.all().any(comments::bot),
        }
    }

    /// Whether something that happened besides the comments is by those asked for.
    pub fn takes(&self, event: &Event) -> bool {
        match self.who {
            Who::All => true,
            Who::Humans => !event.bot,
            Who::Bots => event.bot,
        }
    }

    /// The comments of a thread that go to an agent: those with a text the user can see. None
    /// if the first one is not among them, as the others answer it.
    pub fn sent<'a>(&self, marks: &Marks, entry: &Entry<'a>) -> Vec<&'a Value> {
        let seen = |item: &&Value| {
            let hidden = (marks.note(item)).is_some_and(|note| note.hidden.is_some());
            let text = item["body"].as_str().unwrap_or_default();
            let node = item["node_id"].as_str().unwrap_or_default();
            !text.trim().is_empty() && (!hidden || self.opened.contains(node))
        };
        if !seen(&entry.item) {
            return vec![];
        }
        entry.all().filter(seen).collect()
    }

    fn can_choose(&self, marks: &Marks, entry: &Entry) -> bool {
        !entry.resolved(marks) && !self.sent(marks, entry).is_empty()
    }

    /// Drops what was chosen and cannot be sent any more. One that is not loaded here stays.
    fn prune(&mut self, marks: &Marks, entries: &[Entry]) {
        for entry in self.picked(entries) {
            if !self.can_choose(marks, entry)
                && let Some(key) = entry.key()
            {
                self.chosen.remove(&key);
            }
        }
    }

    /// The box that chooses a comment or thread.
    pub fn choose(&mut self, ui: &mut Ui, marks: &Marks, entry: &Entry) {
        let Some(key) = entry.key().filter(|_| self.can_choose(marks, entry)) else {
            return;
        };
        let mut on = self.chosen.contains(&key);
        let choice = ui
            .checkbox(&mut on, "Choose")
            .on_hover_text("Send this and other comments to an agent in one message");
        let name = format!(
            "Choose the {} by @{}",
            key.0.said(),
            comments::author(entry.item)
        );
        controls::name(&choice, &name);
        if choice.changed() && !self.chosen.remove(&key) {
            self.chosen.insert(key);
        }
    }

    /// The filter, with the number of comments behind each choice, and Choose all.
    pub fn filter(&mut self, ui: &mut Ui, marks: &Marks, entries: &[Entry], choose: bool) {
        let all = entries
            .iter()
            .map(|entry| entry.all().count())
            .sum::<usize>();
        let bots = entries.iter().flat_map(Entry::all);
        let bots = bots.filter(|item| comments::bot(item)).count();
        let names = [
            (Who::All, format!("All {all}")),
            (Who::Humans, format!("Humans {}", all - bots)),
            (Who::Bots, format!("Bots {bots}")),
        ];
        ui.horizontal_wrapped(|ui| {
            let options = names.each_ref().map(|(who, name)| (*who, name.as_str()));
            if let Some(who) = controls::segmented(ui, self.who, &options) {
                self.who = who;
            }
            if choose {
                let mut left = (entries.iter())
                    .filter(|entry| entry.key().is_some_and(|key| !self.chosen.contains(&key)))
                    .filter(|entry| self.shows(entry) && self.can_choose(marks, entry))
                    .filter_map(Entry::key)
                    .peekable();
                let button = controls::ghost_button(ui, left.peek().is_some(), "Choose all");
                let button = button.on_hover_text("Choose every unresolved comment shown here");
                if button.clicked() {
                    let left: Vec<_> = left.collect();
                    self.chosen.extend(left);
                }
            }
        });
        if !entries.is_empty() && !entries.iter().any(|entry| self.shows(entry)) {
            ui.weak(match self.who {
                Who::Bots => "No bot comments.",
                _ => "No human comments.",
            });
        }
    }

    fn picked<'e, 'a>(&self, entries: &'e [Entry<'a>]) -> Vec<&'e Entry<'a>> {
        if self.chosen.is_empty() {
            return vec![];
        }
        let chosen = |entry: &&Entry| entry.key().is_some_and(|key| self.chosen.contains(&key));
        entries.iter().filter(chosen).collect()
    }

    pub fn empty(&self) -> bool {
        self.chosen.is_empty()
    }

    /// Whether a chosen comment is among those read by now.
    pub fn any(&self, entries: &[Entry]) -> bool {
        !self.picked(entries).is_empty()
    }

    /// The button that prepares one message with the chosen comments, in the order they have here.
    /// `shared` is where this lives.
    pub fn batch(
        &mut self,
        shared: &Arc<Mutex<Self>>,
        ui: &mut Ui,
        marks: &Marks,
        header: &Header,
        links: &mut Links,
        entries: &[Entry],
    ) {
        self.prune(marks, entries);
        let picked = self.picked(entries);
        let count = picked.len();
        let apart = picked.iter().filter(|entry| !self.shows(entry)).count();
        ui.horizontal_wrapped(|ui| {
            let label = match count {
                0 => "Send to agent".to_owned(),
                count => format!("Send {count} to agent"),
            };
            let send = controls::primary_button(ui, count > 0, &label).on_hover_text(
                "Review one prompt with the chosen comments. No GitHub reply will be posted.",
            );
            if send.clicked() {
                let threads: Vec<_> = picked.iter().map(|entry| self.sent(marks, entry)).collect();
                if let Some((mut request, fit)) = Request::comments(header, &threads) {
                    let sent = picked.iter().take(fit).filter_map(|entry| entry.key());
                    request.taken = Some(Taken(shared.clone(), sent.collect()));
                    links.help = Some(request);
                    if fit < count {
                        let rest = count - fit;
                        toast::info(
                            ui.ctx(),
                            format!("{fit} of {count} comments fit into one message. The other {rest} stay chosen."),
                        );
                    }
                }
            } else if controls::ghost_button(ui, count > 0, "Clear choice").clicked() {
                self.chosen.clear();
            }
            if apart > 0 {
                ui.weak(format!("{apart} of them not in this filter"));
            }
        });
    }
}

#[cfg(test)]
pub(super) mod tests;
