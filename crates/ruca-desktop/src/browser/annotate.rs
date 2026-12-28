//! Orca's element picker for a page inside the window, and the notes made with it. The user
//! starts it from the toolbar; a click then picks an element to copy or to comment on, and
//! the notes wait below the page until the user hands them to an agent.
mod draw;
mod note;
pub(super) mod page;

use super::{Page, Uuid, egui};
use crate::{Desktop, controls, icons::Icon, job::Job, tabs::Tab, theme, toast};
use draw::{Drawing, End};
use egui::{Event, Key, Modifiers, RichText, Ui};
pub(super) use note::Note;
use note::{COMMENT, Element, Picture, Shot, contents, message};
use page::{Mark, Place};
use std::path::{Path, PathBuf};
use wry::WebViewExtMacOS;

/// Orca's limits for a page and for a selection.
const MAX: usize = 20;
const MOST: usize = 32;
/// The toast that offers a discarded drawing again, and the seconds it stays.
const DISCARDED: &str = "page-drawing-discarded";
const AGAIN: f64 = 5.0;

/// Where the user sends the notes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Target {
    Terminal(Uuid),
    Chat,
}

/// What the page shows at a tracked element.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Shown {
    /// The number of its note.
    Note(usize),
    /// Its number in the selection, or among the elements of the card.
    Selected(usize),
    /// The outline alone: the card is on no other element.
    Card,
}

/// The picture of the page to draw on, until it is there.
enum Capture {
    /// Asked for by the user. A page that a menu still covers would give none.
    Wanted,
    Asked(u64),
    Reading(Job<Drawing>),
}

#[derive(Default)]
pub(super) struct Annotate {
    /// Started from the toolbar, until stopped. An open card holds the picker still.
    on: bool,
    /// The last pick asked for. A stop outdates it, so a late answer finds no taker.
    request: u64,
    waiting: bool,
    /// The pick asked for adds its element to the selection, or takes it out.
    adding: bool,
    /// Elements picked together, before the user copies or comments on them.
    selected: Vec<Note>,
    problem: Option<&'static str>,
    /// The picked element, while the user decides what to do with it.
    card: Option<Note>,
    focus: bool,
    composing: bool,
    pub notes: Vec<Note>,
    folded: bool,
    clearing: bool,
    copying: Option<Job<egui::ColorImage>>,
    /// The elements whose places the page was last asked for, and which asking it was.
    tracked: Vec<(u64, Shown)>,
    turn: u64,
    /// The terminals notes can go to.
    pub targets: Vec<(Uuid, String)>,
    ask: Option<Target>,
    capture: Option<Capture>,
    /// It stays when the page goes on, for only its picture is drawn on.
    drawing: Option<Drawing>,
    discarded: Option<Drawing>,
}

pub(super) fn unsent<'a>(notes: impl IntoIterator<Item = &'a Note>) -> Option<&'a str> {
    let mut notes = notes.into_iter();
    let note = notes.find(|note| !note.sent && !note.comment.trim().is_empty())?;
    Some(&note.element.address)
}

impl Annotate {
    /// Whether the pointer over the page is the picker's.
    pub fn picking(&self) -> bool {
        self.on && self.card.is_none()
    }

    /// Whether a drawing is shown in the page's place.
    pub fn drawing(&self) -> bool {
        self.drawing.is_some()
    }

    /// Whether the drawing has something to undo, and to redo.
    pub fn steps(&self) -> (bool, bool) {
        self.drawing.as_ref().map_or((false, false), Drawing::steps)
    }

    fn start(&mut self) {
        self.on = true;
        self.problem = None;
    }

    fn draw(&mut self) {
        self.stop();
        self.capture = Some(Capture::Wanted);
    }

    pub fn captured(&mut self, ctx: &egui::Context, request: u64, picture: Option<Vec<u8>>) {
        if !matches!(self.capture, Some(Capture::Asked(asked)) if asked == request) {
            return;
        }
        let draw = ctx.clone();
        self.capture = picture
            .map(|tiff| Capture::Reading(Job::start(ctx, move || Drawing::read(&draw, &tiff))));
        if self.capture.is_none() {
            toast::info(ctx, "The page could not be captured to draw on. Try again.");
        }
    }

    /// Ends the drawing, and offers one with marks again for a moment.
    fn discard(&mut self, ctx: &egui::Context) {
        ctx.request_repaint();
        if let Some(drawing) = self.drawing.take()
            && !drawing.is_empty()
        {
            self.discarded = Some(drawing);
            toast::action(ctx, "Drawing discarded", "", "Undo", DISCARDED, AGAIN);
        }
    }

    /// Whether the drawing took all of the page's space.
    fn draw_over(&mut self, ui: &mut Ui, page: &Page, focused: bool) -> bool {
        let ctx = ui.ctx().clone();
        if matches!(self.capture, Some(Capture::Wanted)) {
            if page.shown.is_some() {
                self.request += 1;
                self.capture = Some(Capture::Asked(self.request));
                if let Some(native) = &page.native {
                    native.capture(self.request);
                }
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
        }
        if self.discarded.is_some() {
            if toast::acted(&ctx, DISCARDED) {
                self.stop();
                self.drawing = self.discarded.take();
            } else if !toast::showing(&ctx, DISCARDED) {
                self.discarded = None;
            }
        }
        if let Some(Capture::Reading(job)) = &self.capture
            && let Some(read) = job.poll()
        {
            self.capture = None;
            match read {
                Ok(drawing) => self.drawing = Some(drawing),
                Err(e) => toast::info(&ctx, format!("The page could not be drawn on. {e}")),
            }
        }
        let Some(drawing) = &mut self.drawing else {
            return false;
        };
        match drawing.show(ui, focused) {
            None => (),
            Some(End::Left) => self.discard(&ctx),
            Some(End::Copied(image)) => {
                self.drawing = None;
                ctx.copy_image(image);
                toast::info(&ctx, "Drawing copied. Paste it into your agent with ⌘V.");
            }
            Some(End::Failed(e)) => {
                toast::info(&ctx, format!("The drawing was not copied. {e} Try again."));
            }
        }
        true
    }

    /// Ends the picker. A comment being written is the user's, and stays.
    pub fn stop(&mut self) {
        self.on = false;
        self.waiting = false;
        self.request += 1;
        self.capture = None;
        self.selected.clear();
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

    /// The page of a comment that no agent has yet.
    pub fn unsent(&self) -> Option<&str> {
        unsent(self.notes.iter().chain(&self.card))
    }

    /// Takes back what `into_notes` gave.
    pub fn bring_back(&mut self, notes: Vec<Note>) {
        // The next pick must not get the number of a note that is here already.
        let ids = notes.iter().flat_map(Note::parts).map(|note| note.id);
        self.request = self.request.max(ids.max().unwrap_or_default());
        self.notes = notes;
    }

    /// All that a closed page leaves, with a comment that was still being written.
    pub fn into_notes(mut self) -> Vec<Note> {
        self.notes.extend(self.card.take());
        self.notes
    }

    /// The user picks what is at a point of the page, to `add` it to the selection or for all
    /// that is selected.
    pub fn pick(&mut self, page: &Page, at: (f64, f64), add: bool) {
        if !self.picking() || self.waiting {
            return;
        }
        self.request += 1;
        self.waiting = true;
        self.adding = add;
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
        let before = |note: &Note| element.known.contains(&note.id);
        if let Some(at) = self.selected.iter().position(before) {
            if self.adding {
                self.selected.remove(at);
            } else {
                self.comment(page);
            }
            return;
        }
        if self.selected.len() >= MOST {
            self.problem = Some("A selection takes 32 elements.");
            return;
        }
        let draw = ctx.clone();
        self.selected.push(Note {
            id: request,
            element,
            more: Vec::new(),
            comment: String::new(),
            shot: picture.map_or(Shot::Missing, |tiff| {
                Shot::Saving(Job::start(ctx, move || Picture::save(&draw, &tiff)))
            }),
            stale: false,
            sent: false,
        });
        if !self.adding {
            self.comment(page);
        }
    }

    /// Opens the card on all that is selected.
    fn comment(&mut self, page: &Page) {
        let mut parts = std::mem::take(&mut self.selected).into_iter();
        self.card = parts.next().map(|mut note| {
            note.more = parts.collect();
            note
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
        let (mut marks, mut gone, mut picked) = (Vec::new(), Vec::new(), None);
        for ((id, shown), place) in self.tracked.iter().zip(places) {
            let Some(place) = place else {
                gone.push(*id);
                continue;
            };
            let (number, selected) = match *shown {
                Shown::Note(number) => (number, false),
                Shown::Selected(number) => (number, true),
                Shown::Card => {
                    picked = Some(place);
                    continue;
                }
            };
            marks.push(Mark {
                number,
                place,
                selected,
            });
        }
        let notes = self.notes.iter_mut().chain(&mut self.selected);
        for note in notes.chain(&mut self.card) {
            let left = note.parts().any(|part| gone.contains(&part.id));
            note.stale |= left;
        }
        let card = self.card.as_ref().map(|_| picked);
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
        // The picker's keys come to the window, and what the user types never to the page.
        if self.picking()
            && let Some(view) = &page.view
            && super::native::has_keys(&view.webview())
        {
            let _ = view.focus_parent();
        }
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
        let mut shown = Vec::new();
        for (number, note) in (1..).zip(&self.notes).filter(|(_, note)| !note.stale) {
            shown.extend(note.parts().map(|part| (part.id, Shown::Note(number))));
        }
        match &self.card {
            Some(card) if card.stale => (),
            Some(card) if card.more.is_empty() => shown.push((card.id, Shown::Card)),
            card => {
                let parts = card.iter().flat_map(Note::parts).chain(&self.selected);
                shown.extend(
                    (1..)
                        .zip(parts)
                        .filter(|(_, part)| !part.stale)
                        .map(|(number, part)| (part.id, Shown::Selected(number))),
                );
            }
        }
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
        let active = self.on || self.capture.is_some() || self.drawing();
        let label = if active {
            "Stop annotating"
        } else {
            "Annotate, grab or draw"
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
        if active {
            let edge = egui::Stroke::new(1.0_f32, theme::palette(ui.ctx()).link);
            let inside = egui::StrokeKind::Inside;
            ui.painter().rect_stroke(button.rect, 4, edge, inside);
        }
        if button.clicked() {
            self.discard(ui.ctx());
            self.stop();
            if !active {
                self.start();
            }
        }
        button.context_menu(|ui| {
            for (icon, label, draw) in [
                ("SquareMousePointer", "Annotate page element", false),
                ("PenTool", "Draw on screenshot", true),
            ] {
                let icon = Icon::named(icon);
                if ui
                    .add_enabled(!active, controls::menu_row(ui, icon, label))
                    .clicked()
                {
                    if draw {
                        self.draw();
                    } else {
                        self.start();
                    }
                    ui.close();
                }
            }
        });
    }

    /// The card and the notes, in a strip of their own: the page is a native view, which
    /// nothing drawn here can lie over. A drawing takes the page's space too, and says so.
    pub fn show(&mut self, ui: &mut Ui, page: &Page, focused: bool, find_open: bool) -> bool {
        let notes = self.notes.iter_mut().chain(&mut self.selected);
        for note in notes.chain(&mut self.card) {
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
        if self.draw_over(ui, page, focused) {
            self.sync(page);
            return true;
        }
        let field = ui.id().with("page-note");
        let owns = ui.memory(|m| m.has_focus(field));
        let composed = controls::ime_navigation(ui, &mut self.composing, owns);
        if (self.on || self.capture.is_some())
            && focused
            && !find_open
            && !composed
            && !crate::focus::in_menu(ui.ctx())
            && ui.memory(|m| m.top_modal_layer().is_none())
        {
            if !crate::focus::elsewhere(ui.ctx(), ui.max_rect())
                && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
            {
                self.stop();
            } else if self.picking() && ui.memory(|m| m.focused().is_none()) {
                self.keys(ui, page);
            }
        }
        if self.on || self.capture.is_some() || self.card.is_some() || !self.notes.is_empty() {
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
                            } else if self.capture.is_some() {
                                ui.weak("Capturing the page to draw on it…");
                            } else if self.on {
                                self.hint(ui);
                                if !self.selected.is_empty() {
                                    self.selection(ui, page);
                                }
                            }
                            if !self.notes.is_empty() {
                                self.tray(ui);
                            }
                        });
                });
        }
        self.sync(page);
        false
    }

    /// The keys of the picker, while nothing in the window is typed in.
    fn keys(&mut self, ui: &Ui, page: &Page) {
        for (key, way) in [
            (Key::ArrowUp, "up"),
            (Key::ArrowDown, "down"),
            (Key::ArrowLeft, "left"),
            (Key::ArrowRight, "right"),
        ] {
            if ui.input_mut(|i| i.consume_key(Modifiers::NONE, key))
                && !self.waiting
                && let Some(native) = &page.native
            {
                native.step(way);
            }
        }
        let (add, pick) = ui.input_mut(|i| {
            let add = i.consume_key(Modifiers::SHIFT, Key::Enter)
                || i.consume_key(Modifiers::COMMAND, Key::Enter);
            (add, add || i.consume_key(Modifiers::NONE, Key::Enter))
        });
        if pick && let Some(at) = page.native.as_ref().and_then(|native| native.aimed()) {
            self.pick(page, at, add);
        }
        if self.selected.is_empty() {
            return;
        }
        let taken = ui.input_mut(|i| {
            let asked = |event: &Event| matches!(event, Event::Copy | Event::Cut);
            let at = i.events.iter().position(asked)?;
            Some(i.events.remove(at))
        });
        if let Some(event) = taken {
            self.copy(ui.ctx(), event == Event::Cut);
        }
    }

    /// Copies what is selected. To cut lets go of the selection too, as Orca does, and
    /// leaves the page as it is.
    fn copy(&mut self, ctx: &egui::Context, cut: bool) {
        ctx.copy_text(contents(self.selected.iter()));
        let done = if cut { "Cut" } else { "Copied" };
        toast::info(
            ctx,
            match self.selected.len() {
                1 => format!("{done} 1 element"),
                n => format!("{done} {n} elements"),
            },
        );
        if cut {
            self.selected.clear();
        }
    }

    fn selection(&mut self, ui: &mut Ui, page: &Page) {
        controls::category(ui, "Selected elements");
        let mut removed = None;
        for (at, note) in self.selected.iter().enumerate() {
            if head(ui, Some((at + 1, "element")), note) {
                removed = Some(at);
            }
        }
        if let Some(at) = removed {
            self.selected.remove(at);
        }
        ui.horizontal_wrapped(|ui| {
            let ready = !self.waiting && !self.selected.is_empty();
            if controls::primary_button(ui, ready, "Comment on selection").clicked() {
                self.comment(page);
            }
            if controls::ghost_button(ui, true, "Copy selection").clicked() {
                self.copy(ui.ctx(), false);
            }
            if controls::ghost_button(ui, true, "Cut selection")
                .on_hover_text("Copies the elements and clears the selection. The page stays.")
                .clicked()
            {
                self.copy(ui.ctx(), true);
            }
            if controls::ghost_button(ui, true, "Clear selection").clicked() {
                self.selected.clear();
            }
        });
    }

    fn hint(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            if let Some(problem) = self.problem {
                ui.colored_label(ui.visuals().error_fg_color, problem);
            } else if self.waiting {
                ui.weak("Reading the element…");
            } else {
                ui.weak(
                    "Click an element to copy it or comment on it. Shift-click selects several. \
                     The arrow keys move through the page, and Return picks. Esc stops.",
                );
            }
        });
        if controls::ghost_button(ui, !self.waiting, "Draw on screenshot").clicked() {
            self.draw();
        }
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
                toast::copy(ui.ctx(), contents(card.parts()), "contents");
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
        } else if cancel
            && let Some(mut card) = self.card.take()
            && self.on
            && !card.more.is_empty()
        {
            // Back to the selection the comment was for.
            let more = std::mem::take(&mut card.more);
            card.comment.clear();
            self.selected = std::iter::once(card).chain(more).collect();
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
                    if head(ui, Some((at + 1, "note")), note) {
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
        let ready = !self.notes.iter().flat_map(Note::parts).any(saving);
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

/// A note's first line: its number among others of its kind, the element, and what became of
/// it. Whether the user removes it.
fn head(ui: &mut Ui, number: Option<(usize, &str)>, note: &Note) -> bool {
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let removed = number.is_some_and(|(number, kind)| {
                controls::small_icon_button(ui, Icon::Close, &format!("Remove {kind} {number}"))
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
                let label = note.label();
                let label = match number {
                    Some((number, _)) => format!("{number}. {label}"),
                    None => label,
                };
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
            crate::motion::spinner(ui);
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
