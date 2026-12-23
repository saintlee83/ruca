//! Orca's element picker for a page inside the window, and the notes made with it. The user
//! starts it from the toolbar; a click then picks an element to copy or to comment on, and
//! the notes wait below the page until the user hands them to an agent.
mod note;
pub(super) mod page;

use super::{Page, Uuid, egui};
use crate::{Desktop, controls, icons::Icon, job::Job, tabs::Tab, theme, toast};
use egui::{Key, Modifiers, RichText, Ui};
pub(super) use note::Note;
use note::{COMMENT, Element, Picture, Shot, message};
use page::Place;
use std::path::{Path, PathBuf};

/// Orca's limit for a page.
const MAX: usize = 20;

/// Where the user sends the notes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Target {
    Terminal(Uuid),
    Chat,
}

#[derive(Default)]
pub(super) struct Annotate {
    /// Started from the toolbar, until stopped. An open card holds the picker still.
    on: bool,
    /// The last pick asked for. A stop outdates it, so a late answer finds no taker.
    request: u64,
    waiting: bool,
    problem: Option<&'static str>,
    /// The picked element, while the user decides what to do with it.
    card: Option<Note>,
    focus: bool,
    composing: bool,
    pub notes: Vec<Note>,
    folded: bool,
    clearing: bool,
    copying: Option<Job<egui::ColorImage>>,
    /// The elements whose places the page was last asked for, each with the number it shows,
    /// none for the card's; and which asking it was.
    tracked: Vec<(u64, Option<usize>)>,
    turn: u64,
    /// The terminals notes can go to.
    pub targets: Vec<(Uuid, String)>,
    ask: Option<Target>,
}

impl Annotate {
    /// Whether the pointer over the page is the picker's.
    pub fn picking(&self) -> bool {
        self.on && self.card.is_none()
    }

    fn start(&mut self) {
        self.on = true;
        self.problem = None;
    }

    /// Ends the picker. A comment being written is the user's, and stays.
    pub fn stop(&mut self) {
        self.on = false;
        self.waiting = false;
        self.request += 1;
        self.card.take_if(|card| card.comment.trim().is_empty());
    }

    /// The page the notes were made on is gone from the view.
    pub fn left_page(&mut self) {
        self.stop();
        for note in self.notes.iter_mut().chain(&mut self.card) {
            note.stale = true;
        }
        // `tracked` stays, for the next `refresh` to see that its markers have to go.
        self.turn += 1;
    }

    /// All that a closed page leaves, with a comment that was still being written.
    pub fn into_notes(mut self) -> Vec<Note> {
        self.notes.extend(self.card.take());
        self.notes
    }

    /// The user clicked at a point of the page while picking.
    pub fn pick(&mut self, page: &Page, at: (f64, f64)) {
        if !self.picking() || self.waiting {
            return;
        }
        self.request += 1;
        self.waiting = true;
        self.problem = None;
        if let Some(native) = &page.native {
            native.pick(self.request, at);
        }
    }

    pub fn picked(
        &mut self,
        ctx: &egui::Context,
        page: &Page,
        request: u64,
        answer: Option<&str>,
        picture: Option<Vec<u8>>,
    ) {
        if !self.waiting || request != self.request {
            return;
        }
        self.waiting = false;
        let Some(element) = answer.and_then(Element::read) else {
            self.problem = Some("This element could not be read. Click another one.");
            return;
        };
        let draw = ctx.clone();
        self.card = Some(Note {
            id: request,
            element,
            comment: String::new(),
            shot: picture.map_or(Shot::Missing, |tiff| {
                Shot::Saving(Job::start(ctx, move || Picture::save(&draw, &tiff)))
            }),
            stale: false,
            sent: false,
        });
        self.focus = true;
        if let Some(view) = &page.view {
            // The keys go to the comment.
            let _ = view.focus_parent();
        }
    }

    /// The page told where the tracked elements are now.
    pub fn moved(&mut self, page: &Page, turn: u64, answer: Option<&str>) {
        if turn != self.turn {
            return;
        }
        let places = answer.and_then(|json| serde_json::from_str::<Vec<Option<Place>>>(json).ok());
        let Some(places) = places.filter(|places| places.len() == self.tracked.len()) else {
            return;
        };
        let place = |id| {
            let at = self
                .tracked
                .iter()
                .position(|(tracked, _)| *tracked == id)?;
            places[at]
        };
        let mut marks = Vec::new();
        for (at, note) in self.notes.iter_mut().enumerate().filter(|(_, n)| !n.stale) {
            match place(note.id) {
                Some(rect) => marks.push((at + 1, rect)),
                None => note.stale = true,
            }
        }
        let card = self.card.as_mut().filter(|card| !card.stale).map(|card| {
            let rect = place(card.id);
            card.stale = rect.is_none();
            rect
        });
        if let Some(native) = &page.native {
            native.mark(&marks, card);
            if !self.tracked.is_empty() {
                let ids: Vec<u64> = self.tracked.iter().map(|(id, _)| *id).collect();
                native.track(self.turn, &ids, false);
            }
        }
    }

    /// Tells the page's view what the picker and the notes want of it.
    fn sync(&mut self, page: &Page) {
        let Some(native) = &page.native else {
            return;
        };
        native.picker(
            self.on,
            self.picking(),
            self.waiting || self.card.as_ref().is_some_and(|card| !card.stale),
        );
        if let Some(ids) = self.refresh() {
            if ids.is_empty() {
                native.mark(&[], None);
            }
            native.track(self.turn, &ids, true);
        }
    }

    /// The elements to ask the page about anew, once what the markers show has changed.
    fn refresh(&mut self) -> Option<Vec<u64>> {
        let notes = (1..).zip(&self.notes).map(|(n, note)| (note, Some(n)));
        let shown: Vec<_> = notes
            .chain(self.card.iter().map(|card| (card, None)))
            .filter(|(note, _)| !note.stale)
            .map(|(note, number)| (note.id, number))
            .collect();
        if shown == self.tracked {
            return None;
        }
        self.turn += 1;
        self.tracked = shown;
        Some(self.tracked.iter().map(|(id, _)| *id).collect())
    }

    pub fn button(&mut self, ui: &mut Ui, page: &Page, ready: bool) {
        let known = match (&page.view, &page.native) {
            (_, Some(native)) => native.picks(),
            (view, None) => view.is_none(),
        };
        let label = if self.on {
            "Stop annotating"
        } else {
            "Annotate page element"
        };
        let button = ui
            .add_enabled_ui(ready && known, |ui| {
                controls::small_icon_button(ui, Icon::named("SquareMousePointer"), label)
            })
            .inner
            .on_disabled_hover_text(if known {
                "Open a page to annotate it."
            } else {
                "Annotating a page needs macOS 11 or later."
            });
        if self.on {
            let edge = egui::Stroke::new(1.0_f32, theme::palette(ui.ctx()).link);
            let inside = egui::StrokeKind::Inside;
            ui.painter().rect_stroke(button.rect, 4, edge, inside);
        }
        if button.clicked() {
            if self.on {
                self.stop();
            } else {
                self.start();
            }
        }
    }

    /// The card and the notes, in a strip of their own: the page is a native view, which
    /// nothing drawn here can lie over.
    pub fn show(&mut self, ui: &mut Ui, page: &Page, focused: bool, find_open: bool) {
        for note in self.notes.iter_mut().chain(&mut self.card) {
            note.poll();
        }
        if let Some(done) = self.copying.as_ref().and_then(Job::poll) {
            self.copying = None;
            match done {
                Ok(image) => {
                    ui.ctx().copy_image(image);
                    toast::info(ui.ctx(), "Copied screenshot");
                }
                Err(e) => toast::info(ui.ctx(), format!("The screenshot was not copied. {e}")),
            }
        }
        let field = ui.id().with("page-note");
        let owns = ui.memory(|m| m.has_focus(field));
        let composed = controls::ime_navigation(ui, &mut self.composing, owns);
        if self.on
            && focused
            && !find_open
            && !composed
            && !egui::Popup::is_any_open(ui.ctx())
            && ui.memory(|m| m.top_modal_layer().is_none())
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
        {
            self.stop();
        }
        if self.on || self.card.is_some() || !self.notes.is_empty() {
            let most = ui.available_height() * 0.5;
            egui::TopBottomPanel::bottom(ui.id().with("annotate"))
                .frame(
                    egui::Frame::new()
                        .fill(theme::palette(ui.ctx()).card)
                        .inner_margin(egui::Margin::symmetric(12, 6)),
                )
                .max_height(most)
                .show_inside(ui, |ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
                    egui::ScrollArea::vertical()
                        .max_height(most - 12.0)
                        // The panel is as tall as last drawn: let what is new make it grow.
                        .min_scrolled_height(most - 12.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            if self.card.is_some() {
                                self.card(ui, field, focused);
                            } else if self.on {
                                self.hint(ui);
                            }
                            if !self.notes.is_empty() {
                                self.tray(ui);
                            }
                        });
                });
        }
        self.sync(page);
    }

    fn hint(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            if let Some(problem) = self.problem {
                ui.colored_label(ui.visuals().error_fg_color, problem);
            } else if self.waiting {
                ui.weak("Reading the element…");
            } else {
                ui.weak("Click an element of the page to copy it or comment on it. Esc stops.");
            }
        });
    }

    fn card(&mut self, ui: &mut Ui, field: egui::Id, focused: bool) {
        let Some(card) = &mut self.card else { return };
        head(ui, None, card);
        ui.add(egui::Label::new(RichText::new(&card.element.address).size(11.5).weak()).truncate())
            .on_hover_text(&card.element.address);
        let (mut add, mut cancel) = (false, false);
        ui.horizontal(|ui| {
            thumb(ui, &card.shot);
            let comment = ui.add(
                egui::TextEdit::multiline(&mut card.comment)
                    .id(field)
                    .hint_text("What should change here?")
                    .char_limit(COMMENT)
                    .desired_rows(2)
                    .desired_width(f32::INFINITY),
            );
            controls::keep_ime_focus(&comment, self.composing);
            ui.ctx()
                .accesskit_node_builder(field, |node| node.set_label("Comment on the element"));
            if focused && std::mem::take(&mut self.focus) {
                comment.request_focus();
            }
        });
        let full = self.notes.len() >= MAX;
        ui.horizontal_wrapped(|ui| {
            let ready = !full && !card.comment.trim().is_empty();
            add = controls::primary_button(ui, ready, "Add note")
                .on_disabled_hover_text(if full {
                    "A page takes 20 notes. Send or clear some first."
                } else {
                    "Write a comment first."
                })
                .clicked();
            if controls::ghost_button(ui, true, "Copy contents").clicked() {
                toast::copy(ui.ctx(), card.element.contents(), "contents");
            }
            let picture = card.picture().map(|picture| picture.file.clone());
            let ready = picture.is_some() && self.copying.is_none();
            if controls::ghost_button(ui, ready, "Copy screenshot").clicked()
                && let Some(file) = picture
            {
                self.copying = Some(Job::start(ui.ctx(), move || Picture::read(&file)));
            }
            cancel = controls::ghost_button(ui, true, "Cancel").clicked();
        });
        if add {
            self.notes.extend(self.card.take());
            self.folded = false;
        } else if cancel {
            self.card = None;
        }
    }

    fn tray(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let (icon, label) = if self.folded {
                (Icon::ChevronRight, "Expand notes")
            } else {
                (Icon::ChevronDown, "Collapse notes")
            };
            if controls::small_icon_button(ui, icon, label).clicked() {
                self.folded = !self.folded;
            }
            controls::category(ui, "Notes");
            ui.label(
                RichText::new(self.notes.len().to_string())
                    .size(11.0)
                    .weak(),
            );
        });
        if !self.folded {
            let mut removed = None;
            for (at, note) in self.notes.iter_mut().enumerate() {
                ui.push_id(note.id, |ui| {
                    if head(ui, Some(at + 1), note) {
                        removed = Some(at);
                    }
                    ui.horizontal(|ui| {
                        thumb(ui, &note.shot);
                        let comment = ui.add(
                            egui::TextEdit::multiline(&mut note.comment)
                                .char_limit(COMMENT)
                                .desired_rows(1)
                                .desired_width(f32::INFINITY),
                        );
                        ui.ctx().accesskit_node_builder(comment.id, |node| {
                            node.set_label(format!("Comment of note {}", at + 1))
                        });
                        if comment.changed() {
                            note.sent = false;
                        }
                    });
                });
            }
            if let Some(at) = removed {
                self.notes.remove(at);
            }
        }
        let saving = |note: &Note| matches!(note.shot, Shot::Saving(_));
        let ready = !self.notes.iter().any(saving);
        ui.horizontal_wrapped(|ui| {
            if self.clearing {
                ui.label("Clear all notes of this page?");
                if controls::ghost_button(ui, true, "Clear").clicked() {
                    self.notes.clear();
                    self.clearing = false;
                }
                if controls::ghost_button(ui, true, "Keep").clicked() {
                    self.clearing = false;
                }
                return;
            }
            for (id, title) in &self.targets {
                if controls::ghost_button(ui, ready, &format!("Send to {title}")).clicked() {
                    self.ask = Some(Target::Terminal(*id));
                }
            }
            if controls::ghost_button(ui, ready, "Send to Chat").clicked() {
                self.ask = Some(Target::Chat);
            }
            if controls::ghost_button(ui, true, "Copy notes").clicked() {
                let text = message((1..).zip(&self.notes), |_| None);
                toast::copy(ui.ctx(), text, "notes");
            }
            if controls::ghost_button(ui, true, "Clear Notes").clicked() {
                self.clearing = true;
            }
        });
    }

    pub fn take_ask(&mut self) -> Option<Target> {
        self.ask.take()
    }

    /// The notes not yet sent, or all of them once every one was, with their numbers.
    fn outgoing(&self) -> impl Iterator<Item = (usize, &Note)> {
        let again = self.notes.iter().all(|note| note.sent);
        (1..)
            .zip(&self.notes)
            .filter(move |(_, note)| again || !note.sent)
    }

    fn delivered(&mut self) {
        for note in &mut self.notes {
            note.sent = true;
        }
    }
}

/// A note's first line: its number, the element, and what became of it. Whether the user
/// removes the note.
fn head(ui: &mut Ui, number: Option<usize>, note: &Note) -> bool {
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let removed = number.is_some_and(|number| {
                controls::small_icon_button(ui, Icon::Close, &format!("Remove note {number}"))
                    .clicked()
            });
            if note.sent {
                ui.label(RichText::new("Sent").size(11.0).weak());
            }
            if note.stale {
                ui.label(RichText::new("Page changed").size(11.0).weak())
                    .on_hover_text("The page has changed since this note.");
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let label = note.element.label();
                let label = number.map_or(label.clone(), |number| format!("{number}. {label}"));
                ui.add(egui::Label::new(RichText::new(label).size(12.5)).truncate())
                    .on_hover_text(format!(
                        "{}\n{}",
                        note.element.address, note.element.selector
                    ));
            });
            removed
        })
        .inner
    })
    .inner
}

fn thumb(ui: &mut Ui, shot: &Shot) {
    match shot {
        Shot::Ready(picture) => {
            ui.add(egui::Image::new(&picture.thumb).max_size(egui::vec2(80.0, 40.0)));
        }
        Shot::Saving(_) => {
            ui.spinner();
        }
        Shot::Missing => {
            ui.weak("No picture");
        }
    }
}

impl Desktop {
    /// Puts the notes of the page in `id` in front of an agent, for the user to read over and
    /// send.
    pub(super) fn send_page_notes(
        &mut self,
        ctx: &egui::Context,
        workspace: &Path,
        id: Option<Uuid>,
        target: Target,
    ) {
        let Some(tabs) = self.benches.get_mut(workspace) else {
            return;
        };
        let annotate = match id {
            Some(id) => &mut tabs.browser_pages.open(id).annotate,
            None => &mut self.browser.annotate,
        };
        match target {
            Target::Terminal(id) => {
                let panes = tabs.list.iter_mut().filter_map(|tab| match tab {
                    Tab::Terminal(split) => Some(split.leaves_mut()),
                    _ => None,
                });
                let Some(terminal) = panes.flatten().find(|t| t.id() == id && !t.ended) else {
                    toast::info(ctx, "That terminal has ended. The notes are still here.");
                    return;
                };
                let mut files = Vec::new();
                let text = message(annotate.outgoing(), |picture| {
                    files.push(picture.file.clone());
                    Some(picture.file.display().to_string())
                });
                if !terminal.paste_notes(&text, files) {
                    toast::info(
                        ctx,
                        "That terminal would run each pasted line. Start an agent in it, or use Send to Chat.",
                    );
                    return;
                }
                annotate.delivered();
            }
            Target::Chat => {
                let chat = self.chat_panes.entry(workspace.to_owned()).or_default();
                if chat.submitting() {
                    toast::info(ctx, "The chat is sending a message. Try again in a moment.");
                    return;
                }
                let (held, most) = chat.pictures_held();
                let (mut files, mut left) = (Vec::<PathBuf>::new(), 0);
                let text = message(annotate.outgoing(), |picture| {
                    if held + files.len() >= most {
                        left += 1;
                        return None;
                    }
                    files.push(picture.file.to_path_buf());
                    Some(format!("attached image {}", held + files.len()))
                });
                chat.add_to_composer(&text);
                chat.add_pictures(ctx, files);
                annotate.delivered();
                if left > 0 {
                    toast::info(
                        ctx,
                        format!("A message takes {most} images. {left} went without theirs."),
                    );
                }
                tabs.reveal(Tab::Chat);
            }
        }
    }
}

#[cfg(test)]
mod tests;
