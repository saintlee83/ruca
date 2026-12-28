//! The conversation of an agent that runs in a terminal, drawn as a chat draws its own. It is
//! only shown: the turns are handed in for every frame, and nothing can be done to them here.
use super::{
    FileAction, Uuid, Workspace, appearance, controls, edit_cards, egui, ended, find, github_links,
    is_active, message, order, outputs, pictures, reply, span, steers, subagents, timing,
    transcript, walk, worked,
};
use crate::{icons::Icon, toast};
use egui::{Frame, Id, RichText, Ui, vec2};
use ruca_sessions::{
    Store,
    chat::{Provider, Turn, steps},
};
use std::{collections::HashSet, path::Path, sync::Arc};

/// Where the chat is shown, and how the user wants chats to look.
#[derive(Clone, Copy)]
pub(crate) struct Place<'a> {
    pub sessions: &'a Store,
    pub workspace: Workspace<'a>,
    pub width: &'a str,
    pub appearance: &'a appearance::Preferences,
}

pub(crate) struct Shown<'a> {
    pub agent: Provider,
    pub turns: &'a Arc<Vec<Turn>>,
    /// Ruca's own chat that keeps the pictures of these turns.
    pub chat: Option<Uuid>,
    /// The agent's folder as the agent itself tells it, from which the files it names are looked
    /// for.
    pub cwd: &'a Path,
    /// There is more before these turns.
    pub earlier: bool,
    pub works: bool,
    /// The agent asked something in the terminal.
    pub waits: bool,
}

#[derive(Default)]
pub(crate) struct View {
    find: find::Find,
    walk: walk::Walk,
    ended: ended::Ended,
    pictures: pictures::Pictures,
    markdown: egui_commonmark::CommonMarkCache,
    folds: subagents::Folds,
    cards: edit_cards::EditCards,
    outputs: outputs::Outputs,
    /// The turns whose steps are open, and the long prompts that are.
    unfolded: HashSet<u64>,
    order: order::Order,
    prompts: HashSet<(u64, usize)>,
    style: Option<appearance::Resolved>,
    geometry: transcript::Geometry,
    file: Option<FileAction>,
}

fn scope<'a>(place: Place<'a>, chat: Option<Uuid>) -> Option<pictures::Scope<'a>> {
    chat.map(|owner| pictures::Scope {
        owner,
        sessions: place.sessions,
        files: place.workspace.files,
    })
}

impl View {
    pub(crate) fn open_find(&mut self) {
        self.find.open();
    }

    /// Goes to the end of the chat, and follows it from then on.
    pub(crate) fn latest(&mut self) {
        self.walk.go_to_end();
    }

    /// The turns are not what they were in the last frame.
    pub(crate) fn changed(&mut self) {
        self.find.stale();
    }

    /// What everything of the chat is drawn in.
    pub(crate) fn frame(&mut self, ctx: &egui::Context, place: Place<'_>) -> Frame {
        let style = place.appearance.resolve(ctx, place.width);
        let fill = style.palette.background;
        if self.style.as_ref() != Some(&style) {
            self.find.restyle();
            self.geometry.forget();
            self.style = Some(style);
        }
        Frame::new().fill(fill).inner_margin(10)
    }

    /// Goes before the message box is drawn. Reports whether a picture covers the chat, which
    /// has the keys then.
    pub(crate) fn begin(
        &mut self,
        ui: &mut Ui,
        place: Place<'_>,
        turns: &[Turn],
        chat: Option<Uuid>,
        composer: Id,
        writable: bool,
    ) -> bool {
        if let Some(style) = &self.style {
            style.apply(ui);
        }
        let viewing = self
            .pictures
            .begin(ui, scope(place, chat), turns, false, None);
        // What is typed while nothing has the keyboard is not for a program in a terminal.
        let (idle, asked) = (false, false);
        self.walk
            .begin(ui, composer, writable && !viewing, idle, asked);
        viewing
    }

    /// Draws the turns, and `below` them in the same scrolled view. `scroll` is where that
    /// stands, or nothing while it follows the end. Reports the file the user asks for.
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        place: Place<'_>,
        shown: &Shown<'_>,
        composer: Id,
        scroll: &mut Option<f32>,
        below: impl FnOnce(&mut Ui),
    ) -> Option<FileAction> {
        let style = self
            .style
            .clone()
            .unwrap_or_else(|| place.appearance.resolve(ui.ctx(), place.width));
        // The history can be behind what the agent itself reports, so that alone tells the end.
        let works = shown.works || shown.waits;
        self.ended.begin(ui.ctx(), Some(Uuid::nil()));
        self.ended.read(
            Uuid::nil(),
            [ended::Seen {
                place: 0,
                id: Id::NULL,
                end: (!works).then(|| format!("{:?} is done", shown.agent)),
            }],
        );
        self.ended.tell(ui);
        if self.find.open {
            let source = Some(find::Source::Turns(shown.turns.clone()));
            let first = shown.turns.first().map_or(0, |turn| turn.number);
            self.find.bar(ui, place.sessions, source, first, composer);
        }
        // A jump to a match must win over following new answers.
        let finding = self.find.destination().is_some();
        let follows = self.walk.follows(ui.ctx(), scroll.is_none(), false);
        let mut area = egui::ScrollArea::vertical()
            .id_salt(composer.with("transcript"))
            .auto_shrink(false)
            .animated(!finding && !self.walk.scrolls())
            .stick_to_bottom(!self.find.open && follows);
        if let Some(offset) = *scroll {
            area = area.vertical_scroll_offset(offset);
        }
        // The turns out of view are not drawn, unless the keyboard is among them or can get there.
        let away = ui.memory(|m| m.focused()).is_some_and(|id| id != composer);
        let all = self.find.open
            || away
            || self.walk.marks()
            || controls::all_needed(ui.ctx())
            || egui::Popup::is_any_open(ui.ctx());
        let mut geometry = self.geometry.next(*scroll, all);
        let out = area.show(ui, |ui| {
            self.walk.scroll(ui);
            let origin = ui.cursor().top();
            controls::column(ui, style.width, |ui| {
                ui.spacing_mut().item_spacing.y = 12.;
                if shown.earlier {
                    ui.vertical_centered(|ui| {
                        ui.weak("Only the newest messages are shown here.");
                    });
                }
                let now = jiff::Zoned::now();
                let last = shown.turns.last().map(|turn| turn.number);
                let busy = self.find.open || self.walk.marks();
                let offset = ui.clip_rect().top() - origin;
                let reader = order::Reader::new(ui, composer, busy, follows, offset);
                for turn in shown.turns.iter() {
                    let top = ui.cursor().top();
                    geometry.turn(turn.number, top, origin);
                    let edge = [last == Some(turn.number), false];
                    if geometry.skip(ui, turn, edge) {
                        continue;
                    }
                    let salt = ("cli-turn", turn.number);
                    let mut drawn = ui.new_child(egui::UiBuilder::new().id_salt(salt));
                    self.turn(
                        &mut drawn,
                        place,
                        shown,
                        &style,
                        turn,
                        reader,
                        &mut geometry,
                        &now,
                    );
                    let rect = drawn.min_rect();
                    ui.advance_cursor_after_rect(rect);
                    geometry.measure(ui, turn, edge, (top, rect.size()));
                }
                // What the agent works on now can be missing in what it has written so far.
                if shown.works && !shown.turns.last().is_some_and(is_active) {
                    activity(ui, shown, None);
                }
                below(ui);
            });
            self.walk.end(ui);
        });
        // What is read stays in place when old turns leave or something above it grows.
        let moved = scroll.map_or(0., |_| geometry.moved());
        let (view, content) = (out.inner_rect, out.content_size.y);
        let offset = geometry.back(moved, out.state.offset.y, view, content);
        let offset = offset.max(0.);
        if moved != 0. || geometry.folds {
            ui.ctx().request_discard("keep the same turn on screen");
            ui.ctx().request_repaint();
        }
        if self.find.open {
            geometry.forget();
        }
        self.geometry = geometry;
        let end = out.content_size.y - out.inner_rect.height() - 1.;
        *scroll = (offset < end).then_some(offset);
        self.pictures.finish(ui);
        self.file.take()
    }

    #[allow(clippy::too_many_arguments)]
    fn turn(
        &mut self,
        ui: &mut Ui,
        place: Place<'_>,
        shown: &Shown<'_>,
        style: &appearance::Resolved,
        t: &Turn,
        reader: order::Reader,
        geometry: &mut transcript::Geometry,
        now: &jiff::Zoned,
    ) {
        let top = ui.cursor().top();
        let Place {
            sessions,
            workspace,
            ..
        } = place;
        let assets = scope(place, shown.chat);
        let previews = workspace.behavior.link_previews;
        let (p, leading) = (style.palette, style.leading);
        let last = shown.turns.last().is_some_and(|l| l.number == t.number);
        let running = is_active(t);
        let mut find = false;
        // The first one can have begun before what is read of the session.
        if !t.prompt.is_empty() || !t.image_attachments.is_empty() {
            let at = (t.created_ms > 0).then_some(t.created_ms);
            find |= steers::Bubble {
                id: None,
                turn: t,
                sessions,
                assets,
                leading,
                now,
                find: &mut self.find,
                walk: &mut self.walk,
                pictures: &mut self.pictures,
                unfolded: &mut self.prompts,
            }
            .show(
                ui,
                0,
                &t.prompt,
                &t.image_attachments,
                steers::Fate::Read(at),
            );
        }
        self.walk.start(ui);
        let pieces = steers::pieces(&t.steps, &t.answer);
        let ends = steers::last(&pieces, running);
        if let Some((turn, part)) = self.find.leads_to()
            && turn == t.number
            && order::hides(&pieces, ends, part)
        {
            self.unfolded.insert(turn);
        }
        let mut open = false;
        if !t.steps.is_empty() || t.finished_ms.is_some_and(|at| at > 0) {
            open = self.order.open(ui, t, top, reader, !last, geometry)
                || self.unfolded.contains(&t.number);
            if worked(ui, t, open).clicked() && !running {
                self.order.close(t.number);
                self.unfolded.remove(&t.number);
                self.unfolded.extend((!open).then_some(t.number));
            }
        }
        let folds = ui.cursor().top() - top;
        let mut stood = order::Stood {
            folds: egui::Rangef::point(folds),
            more: None,
        };
        let place = ui.id();
        let whole = order::begin(ui, geometry, t.number, open);
        for (index, piece) in pieces.iter().enumerate() {
            if index > 0 {
                self.walk.start(ui);
            }
            let id = place.with(("steps", index));
            if let Some(mut room) = order::Part::new(ui, id, whole) {
                let ui = &mut *room;
                if open {
                    subagents::Steps {
                        turn: t,
                        cwd: shown.cwd,
                        leading,
                        previews,
                        folds: &mut self.folds,
                        cards: &mut self.cards,
                        outputs: &mut self.outputs,
                        sessions,
                        markdown: &mut self.markdown,
                        action: &mut self.file,
                        pictures: &mut self.pictures,
                        assets,
                        find: &mut self.find,
                        notices: (steers::notices_part(index), piece.steps.start),
                    }
                    .between(ui, piece.steps.clone(), running, whole);
                    let at = (t.session, piece.steps.start);
                    let steps = &t.steps[piece.steps.clone()];
                    self.pictures.viewed(ui, assets, at, steps);
                }
                self.pictures.made(ui, assets, t, piece.steps.clone());
            }
            let below = ui.cursor().top() - top;
            if index == ends {
                stood.folds.max = below;
            } else if index > ends {
                stood.more = Some(below);
            }
            let part = steers::answer_part(index);
            let id = place.with(("words", index));
            if !piece.answer.is_empty()
                && (open || !order::hides(&pieces, ends, part))
                && let Some(mut room) = order::Part::new(ui, id, whole)
            {
                let ui = &mut *room;
                // The same turn can be on screen in Ruca's own chat too.
                let id = ("cli", t.session, index);
                let message = message::Message::new(id, leading, p, shown.cwd, previews);
                let body = find::Body::Reply(piece.answer, &message);
                let answer = self.find.message(ui, t.number, part, body, |ui| {
                    message.show(ui, &mut self.markdown, piece.answer)
                });
                let name = walk::name(t.number, part);
                let at = t.finished_ms.filter(|at| *at > 0 && index == ends);
                let who = format!("{:?}", shown.agent);
                self.walk.message(ui, name, &who, at, body, &answer);
                let files = workspace.files;
                let (_, asked) = reply::menu(
                    ui,
                    &answer,
                    piece.answer,
                    false,
                    Some(&message),
                    files,
                    None,
                );
                find |= asked;
                self.file = message.file().or(self.file.take());
                let below = egui::Rect::from_min_size(answer.rect.left_bottom(), vec2(60., 36.));
                if index == ends
                    && (last
                        || self.walk.on(t.number, part)
                        || ui.rect_contains_pointer(answer.rect.union(below)))
                    && controls::small_icon_button(ui, Icon::Copy, "Copy message").clicked()
                {
                    toast::copy(ui.ctx(), piece.answer.to_owned(), "message");
                }
            }
            let Some(step) = piece.steer else { continue };
            let fate = if step.failed {
                steers::Fate::Unknown
            } else {
                steers::Fate::Read(step.started_ms)
            };
            let images = step.steer.as_ref().map_or(&[][..], |s| &s.images);
            find |= steers::Bubble {
                id: step.id.as_deref(),
                turn: t,
                sessions,
                assets,
                leading,
                now,
                find: &mut self.find,
                walk: &mut self.walk,
                pictures: &mut self.pictures,
                unfolded: &mut self.prompts,
            }
            .show(ui, part + 1, &step.target, images, fate);
        }
        let folded = self.order.stood(ui, t, stood);
        geometry.inside = folded.unwrap_or_else(|| order::end(ui, geometry));
        if open && steps::cut_off(&t.steps) {
            ui.weak("Later steps are not shown.");
        }
        if !running && workspace.changed_files {
            let asked = self.cards.rollup(ui, t, shown.cwd);
            self.file = asked.or(self.file.take());
        }
        if workspace.behavior.opened_pulls {
            github_links::opened(ui, t, workspace.cwd, timing::now_ms(), previews);
        }
        if let Some(error) = t.error.as_ref().filter(|_| !t.was_interrupted()) {
            ui.colored_label(p.destructive, format!("Failed: {error}"));
        }
        if running {
            activity(ui, shown, Some(t.created_ms));
        } else if t.was_interrupted() {
            ui.weak("Interrupted");
        } else if t.state == "failed" && t.error.is_none() {
            ui.colored_label(p.destructive, "Failed");
        }
        if find {
            self.open_find();
        }
    }
}

/// What the agent does now, and since when if that is known.
fn activity(ui: &mut Ui, shown: &Shown<'_>, since: Option<u64>) {
    if shown.waits {
        ui.weak("Waiting for your answer in the terminal");
        return;
    }
    ui.horizontal(|ui| {
        crate::controls::at_work(ui);
        // The minutes go on where nothing turns.
        crate::status_bar::animate(ui.ctx(), std::time::Duration::from_secs(1));
        let line = match since.filter(|at| *at > 0) {
            Some(at) => format!("Working for {}", span(timing::now_ms().saturating_sub(at))),
            None => "Working".to_owned(),
        };
        ui.label(RichText::new(line).size(12.).weak());
    });
}

#[cfg(test)]
mod tests;
