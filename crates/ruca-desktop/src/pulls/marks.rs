//! Resolving review threads, reacting to comments and what the account may edit. The state
//! lives in the window's memory by pull request, so the page and the Checks panel agree and
//! a refresh cannot send twice.

use crate::{controls, icons::Icon, job::Job, theme, toast};
use eframe::egui::{self, RichText, Ui};
use ruca_workspace::github::pull_details::{
    Header, Revision,
    marks::{self, LIMIT, Mark, Note, State},
};
use serde_json::Value;
use std::{
    collections::HashSet,
    path::Path,
    sync::{Arc, Mutex},
};

#[cfg(test)]
type Fake = Arc<dyn Fn(&str, Mark) -> std::io::Result<State> + Send + Sync>;

/// GitHub's names in its order, with what is drawn and what is read aloud.
const REACTIONS: [(&str, &str, &str); 8] = [
    ("THUMBS_UP", "👍", "thumbs up"),
    ("THUMBS_DOWN", "👎", "thumbs down"),
    ("LAUGH", "😄", "laugh"),
    ("HOORAY", "🎉", "hooray"),
    ("CONFUSED", "😕", "confused"),
    ("HEART", "❤", "heart"),
    ("ROCKET", "🚀", "rocket"),
    ("EYES", "👀", "eyes"),
];

#[derive(Default)]
pub(super) struct Marks {
    pub(super) known: marks::Marks,
    reading: Option<Job<marks::Marks>>,
    /// The comments whose reactions were asked for since the page was read.
    asked: HashSet<String>,
    /// The threads and what happened are to be read again, also when there is no comment.
    again: bool,
    error: Option<String>,
    /// The thread or comment being changed. Only one is sent at a time.
    sending: Option<(String, Job<State>)>,
    problem: Option<(String, String)>,
    #[cfg(test)]
    fake: Option<Fake>,
    /// Whether the last read asked for what happened too.
    #[cfg(test)]
    events: bool,
}

pub(super) fn marks(ctx: &egui::Context, path: &Path, rev: &Revision) -> Arc<Mutex<Marks>> {
    let id = egui::Id::new(("pr-marks", path, &rev.repo, rev.number));
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Arc<Mutex<Marks>>>(id).clone())
}

impl Marks {
    #[cfg(test)]
    pub(super) fn reading(&self) -> bool {
        self.reading.is_some()
    }

    /// Collects finished work and reads the state of comments not asked for yet. `fresh`
    /// reads everything again, for a page that was itself just read.
    pub fn poll<'a>(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        rev: &Revision,
        fresh: bool,
        nodes: impl Iterator<Item = &'a str>,
    ) {
        if let Some(result) = self.sending.as_ref().and_then(|(_, job)| job.poll())
            && let Some((node, _)) = self.sending.take()
        {
            match result {
                Ok(state) => {
                    if let Some(resolved) = state.resolved {
                        for thread in self.known.threads.values_mut().filter(|t| t.node == node) {
                            thread.resolved = resolved;
                        }
                    } else {
                        self.known.reactions.insert(node, state.reactions);
                    }
                    // A read that began before the change can carry the state before it.
                    if self.reading.take().is_some() {
                        self.asked.clear();
                        self.again = true;
                    }
                }
                Err(error) => self.problem = Some((node, error.to_string())),
            }
            ctx.request_repaint();
        }
        if fresh {
            self.retry();
        }
        if let Some(result) = self.reading.as_ref().and_then(Job::poll) {
            self.reading = None;
            match result {
                Ok(read) => {
                    self.known.threads = read.threads;
                    self.known.may_edit = read.may_edit;
                    if read.timeline.is_some() {
                        self.known.timeline = read.timeline;
                    }
                    self.known.reactions.extend(read.reactions);
                    self.known.notes.extend(read.notes);
                }
                Err(error) => {
                    self.known.may_edit = None;
                    self.error = Some(error.to_string());
                }
            }
            ctx.request_repaint();
        }
        if self.reading.is_some() || self.error.is_some() {
            return;
        }
        let missing: Vec<_> = nodes
            .filter(|node| !self.asked.contains(*node))
            .take(LIMIT)
            .map(str::to_owned)
            .collect();
        if missing.is_empty() && !self.again {
            return;
        }
        // The comments after the first hundred come without what happened, which is here by then.
        let events = std::mem::take(&mut self.again);
        #[cfg(test)]
        {
            self.events = events;
        }
        self.asked.extend(missing.iter().cloned());
        let (path, rev) = (path.to_owned(), rev.clone());
        self.reading = Some(Job::start(ctx, move || rev.marks(&path, &missing, events)));
    }

    /// False when GitHub said that the account may not edit the pull request.
    pub fn may_edit(&self) -> bool {
        self.known.may_edit != Some(false)
    }

    /// Has what happened read again, after a change made here.
    pub fn reread(&mut self) {
        self.again = true;
    }

    fn retry(&mut self) {
        self.again = true;
        self.reading = None;
        self.error = None;
        self.asked.clear();
    }

    pub fn sending(&self) -> bool {
        self.sending.is_some()
    }

    fn send(&mut self, ctx: &egui::Context, path: &Path, header: &Header, node: &str, mark: Mark) {
        if self.sending.is_some() {
            return;
        }
        self.problem = None;
        let (path, rev, access) = (
            path.to_owned(),
            header.revision.clone(),
            header.access.clone(),
        );
        let (target, worker) = (node.to_owned(), ctx.clone());
        #[cfg(test)]
        let fake = self.fake.clone();
        let job = Job::start(ctx, move || {
            #[cfg(not(test))]
            let result = rev.mark(&path, access.as_ref(), &target, mark);
            #[cfg(test)]
            let result = {
                let _ = (path, access);
                fake.expect("a test must not reach GitHub")(&target, mark)
            };
            // Reported from here because the user may have left this page.
            if result.is_err() {
                let name = format!("{} #{}", rev.repo, rev.number);
                toast::info(
                    &worker,
                    format!("The change to a comment on {name} was not confirmed"),
                );
            }
            result
        });
        self.sending = Some((node.to_owned(), job));
    }

    fn problem(&self, ui: &mut Ui, node: &str) {
        if let Some((_, problem)) = self.problem.as_ref().filter(|(at, _)| at == node) {
            ui.colored_label(theme::palette(ui.ctx()).destructive, problem);
        }
    }

    /// Whether the thread that starts with comment `root` is known to be resolved.
    pub fn resolved(&self, root: &str) -> bool {
        (self.known.threads.get(root)).is_some_and(|thread| thread.resolved)
    }

    /// What GitHub says of a comment or review, once it was read.
    pub fn note(&self, item: &Value) -> Option<&Note> {
        self.known.notes.get(item["node_id"].as_str()?)
    }

    /// Whether the thread that starts with comment `root` is resolved, and the button for it.
    pub fn thread(&mut self, ui: &mut Ui, path: &Path, header: &Header, root: &str) {
        let Some(thread) = self.known.threads.get(root).cloned() else {
            return;
        };
        let mut clicked = false;
        ui.horizontal(|ui| {
            if thread.resolved {
                ui.colored_label(theme::palette(ui.ctx()).status_success, "Resolved");
            }
            let label = if thread.resolved {
                "Unresolve"
            } else {
                "Resolve"
            };
            clicked = ui
                .add_enabled(self.sending.is_none(), egui::Button::new(label).small())
                .clicked();
            if matches!(&self.sending, Some((node, _)) if *node == thread.node) {
                crate::motion::spinner(ui);
            }
        });
        if clicked {
            let mark = Mark::Resolved(!thread.resolved);
            self.send(ui.ctx(), path, header, &thread.node, mark);
        }
        self.problem(ui, &thread.node);
    }

    /// The reactions of one comment or review, and the menu that adds one.
    pub fn reactions(&mut self, ui: &mut Ui, path: &Path, header: &Header, node: &str) {
        let Some(rows) = self.known.reactions.get(node) else {
            return;
        };
        let find = |content: &str| rows.iter().find(|row| row.content == content);
        let idle = self.sending.is_none();
        let mut mark = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for (content, emoji, name) in REACTIONS {
                let Some(row) = find(content).filter(|row| row.count > 0) else {
                    continue;
                };
                let text = RichText::new(format!("{emoji} {}", row.count)).size(12.0);
                let chip = ui.add_enabled(idle, egui::Button::selectable(row.mine, text));
                let plural = if row.count == 1 { "" } else { "s" };
                let label = format!("{} {name} reaction{plural}", row.count);
                ui.ctx()
                    .accesskit_node_builder(chip.id, |node| node.set_label(label.as_str()));
                if chip.on_hover_text(&label).clicked() {
                    mark = Some(Mark::Reaction {
                        content,
                        add: !row.mine,
                    });
                }
            }
            let button = ui
                .add_enabled_ui(idle, |ui| {
                    controls::small_icon_button(ui, Icon::named("SmilePlus"), "Add reaction")
                })
                .inner;
            // Not the button's own ID, which changes when a refresh adds something above it.
            let menu = ui.id().with(("reactions", node));
            egui::Popup::menu(&button).id(menu).show(|ui| {
                ui.horizontal(|ui| {
                    for (content, emoji, name) in REACTIONS {
                        let mine = find(content).is_some_and(|row| row.mine);
                        let text = RichText::new(emoji).size(16.0);
                        let choice = ui.add(egui::Button::selectable(mine, text));
                        let label =
                            format!("{} {name} reaction", if mine { "Remove" } else { "Add" });
                        ui.ctx()
                            .accesskit_node_builder(choice.id, |n| n.set_label(label.as_str()));
                        if choice.on_hover_text(&label).clicked() {
                            mark = Some(Mark::Reaction {
                                content,
                                add: !mine,
                            });
                            ui.close();
                        }
                    }
                });
            });
            if matches!(&self.sending, Some((at, _)) if at == node) {
                crate::motion::spinner(ui);
            }
        });
        if let Some(mark) = mark {
            self.send(ui.ctx(), path, header, node, mark);
        }
        self.problem(ui, node);
    }

    /// Why resolved states, reactions and events are missing, over the comments that lack them.
    pub fn notice(&mut self, ui: &mut Ui) {
        let Some(error) = &self.error else { return };
        ui.weak(format!(
            "Could not read reactions, resolved threads, hidden comments, which are yours and what happened between them. {error}"
        ));
        if controls::ghost_button(ui, true, "Read them again").clicked() {
            self.retry();
        }
    }
}

#[cfg(test)]
mod tests;
