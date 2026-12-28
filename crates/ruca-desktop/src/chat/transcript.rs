//! Window-local transcript paging. Find and quoted-reply jumps keep their
//! own database cursor. Scrolling adds history around that cursor without
//! changing the conversation the composer will send to.
use super::{HISTORY_PAGE, Job, Store, Turn, Uuid, controls, egui, is_active, theme};
use crate::icons::Icon;
use egui::{RichText, Ui};
use std::collections::VecDeque;

const PAGE: usize = HISTORY_PAGE as usize;
const RETAINED: usize = 4 * PAGE;
const PREFETCH: f32 = 600.;
const JUMP: f32 = 48.;
const FOLLOW: f32 = 4.;
/// Turns this close to the view are drawn too: their room is right before they are seen.
pub(super) const NEAR: f32 = 200.;

#[derive(Clone, Copy, PartialEq)]
enum Direction {
    Older,
    Newer,
}

struct Load {
    direction: Direction,
    edge: u64,
    result: Job<Vec<Turn>>,
}

#[derive(Default)]
struct Window {
    owner: Option<(Uuid, Option<u64>)>,
    older: bool,
    /// Exclusive upper bounds for pages evicted at the live edge. Only
    /// these small cursors survive when the reader browses far back.
    newer: Vec<u64>,
    gap: bool,
    paging: Option<Load>,
    error: Option<(Direction, String)>,
    detached: bool,
    anchor: Option<Anchor>,
    restore: Option<Anchor>,
    fills: usize,
    scroll: Option<(egui::Id, f32)>,
}

#[derive(Clone, Copy)]
struct Anchor {
    number: u64,
    content_y: f32,
}

/// The room a turn took when it was last drawn, and what that depends on.
struct Measured {
    number: u64,
    tail: (usize, usize, bool),
    state: String,
    /// Whether it is the last one, with its buttons shown, and the first new one.
    edge: [bool; 2],
    width: f32,
    size: egui::Vec2,
}

#[derive(Default)]
pub(super) struct Geometry {
    rows: Vec<Anchor>,
    measured: Vec<Measured>,
    /// From the frame before, in the order of the turns.
    before: Vec<Measured>,
    /// Whether every turn is drawn.
    all: bool,
    /// How much the turns above the view have grown since the frame before.
    pub(super) grown: f32,
    /// The same of what stands in the turn that is drawn, as far as that is above the view.
    pub(super) inside: f32,
    /// And that of the turn that begins above the view and ends in it or below.
    within: f32,
    /// Whether a turn folds in this frame.
    pub(super) folds: bool,
    /// Where the chat begins on the screen.
    origin: f32,
    blocked: bool,
    restore: Option<Anchor>,
    shift: Option<f32>,
    manual: Option<Direction>,
}

impl Geometry {
    /// For a view that is handed its turns: the next frame after this one, in which the turn at
    /// `offset` is looked for again. With `all`, every turn is drawn.
    pub(super) fn next(&mut self, offset: Option<f32>, all: bool) -> Self {
        let mut rows = self.rows.iter();
        let at = |offset| rows.rfind(|row| row.content_y <= offset);
        Self {
            restore: offset.and_then(at).copied(),
            before: std::mem::take(&mut self.measured),
            all,
            ..Default::default()
        }
    }

    /// How far what is in view has moved with that turn, or in it.
    pub(super) fn moved(&self) -> f32 {
        self.shift.unwrap_or_default() + self.within
    }

    /// How far to scroll to see the same again, after it has moved by so much. If there is less
    /// below it now, egui has already gone from there to the end, which is `offset` then.
    pub(super) fn back(&self, by: f32, offset: f32, view: egui::Rect, content: f32) -> f32 {
        let from = if by != 0. && offset >= content - view.height() {
            offset.max(view.top() - self.origin)
        } else {
            offset
        };
        from + by
    }

    /// Whether what is out of sight has to be drawn as well.
    pub(super) fn whole(&self) -> bool {
        self.all || self.blocked
    }

    /// Whether the turn was drawn before as things stand.
    pub(super) fn knows(&self, number: u64) -> bool {
        self.old(number).is_some()
    }

    /// Find unfolds what it looks through: that room is not kept.
    pub(super) fn forget(&mut self) {
        self.measured.clear();
    }

    pub(super) fn turn(&mut self, number: u64, top: f32, origin: f32) {
        let content_y = top - origin;
        self.origin = origin;
        self.rows.push(Anchor { number, content_y });
        if let Some(anchor) = self.restore.filter(|a| a.number == number) {
            self.shift = Some(content_y - anchor.content_y);
        }
    }

    /// Whether the turn is out of sight and its room is known, which it then keeps. One that
    /// still works grows, and the last one is where Jump to latest takes the keyboard.
    pub(super) fn skip(&mut self, ui: &mut Ui, t: &Turn, edge: [bool; 2]) -> bool {
        let Some(old) = self.old(t.number).filter(|_| !self.all) else {
            return false;
        };
        let same = old.tail == Tail::size(t)
            && old.state == t.state
            && old.edge == edge
            && old.width == ui.available_width();
        let top = ui.cursor().top();
        let near = ui.clip_rect().y_range().expand(NEAR);
        let away = top > near.max || top + old.size.y < near.min;
        let size = old.size;
        if !same || !away || is_active(t) || edge[0] {
            return false;
        }
        ui.allocate_exact_size(size, egui::Sense::hover());
        // A turn that is drawn takes two automatic IDs.
        ui.skip_ahead_auto_ids(1);
        self.measure(ui, t, edge, (top, size));
        true
    }

    fn old(&self, number: u64) -> Option<&Measured> {
        let at = self.before.binary_search_by_key(&number, |m| m.number);
        Some(&self.before[at.ok()?])
    }

    /// Notes the top and the size of a turn.
    pub(super) fn measure(
        &mut self,
        ui: &Ui,
        t: &Turn,
        edge: [bool; 2],
        (top, size): (f32, egui::Vec2),
    ) {
        let inside = std::mem::take(&mut self.inside);
        let old = self.old(t.number);
        let old = old.filter(|m| m.width == ui.available_width());
        if let Some(was) = old.map(|m| m.size.y)
            && top - self.grown + was <= ui.clip_rect().top()
        {
            self.grown += size.y - was;
        } else {
            self.grown += inside;
            self.within += inside;
        }
        self.measured.push(Measured {
            number: t.number,
            tail: Tail::size(t),
            state: t.state.clone(),
            edge,
            width: ui.available_width(),
            size,
        });
    }
}

#[derive(Default)]
struct Tail {
    number: u64,
    writing: bool,
    size: (usize, usize, bool),
}
impl Tail {
    fn size(t: &Turn) -> (usize, usize, bool) {
        (t.answer.len(), t.steps.len(), t.error.is_some())
    }
    fn missed(&self, t: &Turn) -> bool {
        let size = Self::size(t);
        size != (0, 0, false)
            && (t.number > self.number
                || (self.writing && t.number == self.number && self.size != size))
    }
}
struct Reader {
    chat: Uuid,
    tail: Tail,
    marker: Option<u64>,
}

#[derive(Default)]
pub(super) struct Transcript {
    view: Window,
    readers: VecDeque<Reader>,
    last_frame: Option<u64>,
    last_chat: Option<Uuid>,
    focused: bool,
    away: bool,
    held_focus: Option<egui::Id>,
    measured: Vec<Measured>,
    /// Whether every turn is drawn in this frame, and whether the keyboard needs them in the next.
    all: bool,
    keyboard: bool,
    /// What stands over the transcript's end, below Jump to latest.
    pub(super) lift: f32,
}

impl Transcript {
    /// A skipped frame means this pane was not mounted, as on a hidden tab.
    /// Browser/editor focus in the same window is not an absence.
    pub(super) fn begin(&mut self, ui: &Ui, chat: Option<Uuid>) -> bool {
        let frame = ui.ctx().cumulative_frame_nr();
        let focused = ui.input(|i| i.focused);
        let returning =
            self.last_chat != chat || self.last_frame.is_some_and(|f| frame > f.saturating_add(1));
        let changed = self.focused != focused;
        let refresh = self.last_frame.is_some() && (returning || changed) && chat.is_some();
        if refresh {
            self.measured.clear();
        }
        // An open menu closes with the turn it belongs to.
        self.all = controls::all_needed(ui.ctx())
            || std::mem::take(&mut self.keyboard)
            || egui::Popup::is_any_open(ui.ctx());
        self.away = returning || !focused || !self.focused || self.view.detached;
        self.last_frame = Some(frame);
        self.last_chat = chat;
        self.focused = focused;
        if !ui.input(|i| i.pointer.any_down() || i.pointer.any_released()) {
            self.held_focus = ui.memory(|m| m.focused());
        }
        refresh
    }

    pub(super) fn observe(&mut self, id: Uuid, live: &[Turn]) {
        // Do not anchor to the extra row read only to detect more history.
        let live = &live[live.len().saturating_sub(PAGE)..];
        let previous = self
            .readers
            .iter()
            .position(|r| r.chat == id)
            .and_then(|i| self.readers.remove(i));
        let marker = previous.and_then(|reader| {
            reader.marker.or_else(|| {
                if !self.away {
                    return None;
                }
                live.iter()
                    .find(|turn| reader.tail.missed(turn))
                    .map(|turn| turn.number)
            })
        });
        let tail = live
            .last()
            .map(|t| Tail {
                number: t.number,
                writing: is_active(t),
                size: Tail::size(t),
            })
            .unwrap_or_default();
        self.readers.push_front(Reader {
            chat: id,
            tail,
            marker,
        });
        self.readers.truncate(30);
    }

    pub(super) fn marker(&self, chat: Option<Uuid>) -> Option<u64> {
        self.readers.iter().find(|r| Some(r.chat) == chat)?.marker
    }

    pub(super) fn dismiss(&mut self, chat: Option<Uuid>) {
        if let Some(reader) = self.readers.iter_mut().find(|r| Some(r.chat) == chat) {
            reader.marker = None;
        }
    }

    pub(super) fn reflow(&mut self) {
        self.measured.clear();
        if self.view.detached {
            self.view.restore = self.view.anchor;
        }
    }

    pub(super) fn reset(&mut self) {
        self.view = Window::default();
        self.measured.clear();
    }

    /// Whether a pane that was not drawn in `frame` can give up its turns: the next read brings
    /// the newest ones. Whoever scrolled up keeps them, as the chat can go on in the meantime.
    pub(super) fn release(&mut self, frame: u64) -> bool {
        if self.last_frame.is_none_or(|last| last >= frame) || self.view.detached {
            return false;
        }
        self.view.paging = None;
        true
    }

    pub(super) fn off_tail(&self) -> bool {
        self.view.gap || !self.view.newer.is_empty()
    }

    pub(super) fn refresh(
        &mut self,
        id: Uuid,
        before: Option<u64>,
        turns: &mut Vec<Turn>,
        mut fresh: Vec<Turn>,
    ) {
        let owner = Some((id, before));
        let more = fresh.len() > PAGE;
        if more {
            fresh.remove(0);
        }
        if self.view.owner != owner {
            self.view = Window {
                owner,
                ..Default::default()
            };
            turns.clear();
        }
        if self.off_tail() {
            return;
        }
        let keep = self.view.detached || self.view.paging.is_some() || turns.len() > PAGE;
        if keep
            && !turns.is_empty()
            && let Some(first) = fresh.first()
        {
            let cut = turns.partition_point(|t| t.number < first.number);
            if cut == turns.len() {
                // More than one entire page arrived while away. Do not
                // silently join unrelated edges or discard the reader's row.
                self.view.gap = true;
                return;
            }
            if cut == 0 {
                self.view.older = more;
            }
            turns.truncate(cut);
            turns.extend(fresh);
            self.view.bound(turns);
        } else {
            self.view.older = more;
            *turns = fresh;
        }
    }

    pub(super) fn prepare(&mut self, turns: &mut Vec<Turn>, jump: bool, blocked: bool) -> Geometry {
        let before = std::mem::take(&mut self.measured);
        if blocked || jump {
            self.view.paging = None;
            self.view.restore = None;
        } else {
            self.view.poll(turns);
        }
        Geometry {
            rows: Vec::with_capacity(turns.len()),
            blocked: blocked || jump,
            restore: self.view.restore.take(),
            // What is looked for has to be drawn, wherever it is.
            before: if blocked || jump { vec![] } else { before },
            all: self.all,
            ..Default::default()
        }
    }

    pub(super) fn earlier(&self, ui: &mut Ui, geometry: &mut Geometry) {
        if self.view.older {
            self.view.button(ui, geometry, Direction::Older);
        }
    }

    pub(super) fn later(&self, ui: &mut Ui, geometry: &mut Geometry) {
        if !self.view.newer.is_empty() {
            self.view.button(ui, geometry, Direction::Newer);
        }
    }

    pub(super) fn moved_offset(&self, id: egui::Id) -> Option<f32> {
        self.view
            .scroll
            .filter(|(old, _)| self.view.detached && *old != id)
            .map(|(_, y)| y)
    }

    pub(super) fn follows(&self) -> bool {
        !self.view.detached
    }

    pub(super) fn finish(
        &mut self,
        ui: &mut Ui,
        sessions: &Store,
        turns: &mut Vec<Turn>,
        mut shown: egui::scroll_area::ScrollAreaOutput<Geometry>,
        block: bool,
        older_page: bool,
    ) -> bool {
        let mut state = shown.state;
        let viewport = shown.inner_rect;
        if !block {
            // Find unfolds what it looks through: that room is not kept.
            self.measured = std::mem::take(&mut shown.inner.measured);
        }
        // The keyboard stays with a control that is scrolled out of view, and goes on from it.
        // `read_response` would take the focus from a widget that got it by this frame's press.
        let focused = ui.memory(|m| m.focused()).and_then(|id| {
            ui.ctx().viewport(|v| {
                let now = v.this_pass.widgets.get(id);
                now.or_else(|| v.prev_pass.widgets.get(id)).copied()
            })
        });
        self.keyboard = ui.input(|i| i.key_pressed(egui::Key::Tab))
            || focused.is_some_and(|r| {
                let seen = r.interact_rect;
                r.layer_id == ui.layer_id()
                    && viewport.x_range().contains(r.rect.center().x)
                    && (!seen.is_positive() || viewport.contains(seen.center()))
            });
        let limit = (shown.content_size.y - viewport.height()).max(0.);
        // At the end the scroll area itself follows what grows.
        let grown = self.view.detached.then_some(shown.inner.grown);
        if shown.inner.folds && grown.is_none() {
            // The scroll area has the new end from now on, and this frame shows the old one.
            ui.ctx().request_discard("a turn folds");
        }
        let rows = &shown.inner.rows;
        let first_in_view = |top: f32| {
            let row = rows.iter().rfind(|row| row.content_y <= top);
            row.or_else(|| rows.first()).copied()
        };
        if let Some(shift) = shown.inner.shift.or(grown).filter(|d| d.abs() > 0.5) {
            // The actual prior row is the anchor, even if the older page
            // also gained content at the end while its read was pending.
            let content = shown.content_size.y;
            let to = shown.inner.back(shift, state.offset.y, viewport, content);
            state.offset.y = to.clamp(0., limit);
            state.store(ui.ctx(), shown.id);
            self.view.scroll = Some((shown.id, state.offset.y));
            // The next pass looks for this turn again if something takes other room by then. From
            // where it stood before, the view would move by all of this a second time.
            self.view.anchor = first_in_view(state.offset.y);
            ui.ctx()
                .request_discard("keep the same chat turn on screen after paging");
            ui.ctx().request_repaint();
            return false;
        }
        self.view.scroll = Some((shown.id, state.offset.y));
        let top = state.offset.y;
        // Apply this frame's wheel or scrollbar movement before choosing
        // the first visible row. A large drag can cross the whole window.
        self.view.anchor = first_in_view(top);
        let below = (limit - top).max(0.);
        let detached = below > FOLLOW || self.off_tail();
        let returned = self.view.detached && !detached;
        self.view.detached = detached;
        if !block {
            if returned && turns.len() > PAGE && limit > FOLLOW {
                turns.drain(..turns.len() - PAGE);
                self.view.older = true;
                self.view.paging = None;
                self.view.anchor = None;
                ui.ctx().request_repaint();
            } else if let Some(direction) = shown.inner.manual {
                self.view.start(ui.ctx(), sessions, turns, direction);
            } else if self.view.error.is_none() && self.view.paging.is_none() {
                if !self.view.newer.is_empty() && below < PREFETCH && below < top {
                    self.view.start(ui.ctx(), sessions, turns, Direction::Newer);
                } else if self.view.older
                    && top < PREFETCH
                    && ((detached && limit > FOLLOW)
                        || (limit <= FOLLOW && self.view.fills < 4 && turns.len() < RETAINED))
                {
                    self.view.fills += usize::from(limit <= FOLLOW);
                    self.view.start(ui.ctx(), sessions, turns, Direction::Older);
                }
            }
        }
        if older_page || self.off_tail() || below > JUMP {
            let at = egui::pos2(viewport.center().x, viewport.bottom() - 24. - self.lift);
            let response = egui::Area::new(ui.id().with("jump-latest"))
                .pivot(egui::Align2::CENTER_CENTER)
                .fixed_pos(at)
                .movable(false)
                .order(egui::Order::Foreground)
                .show(ui.ctx(), |ui| {
                    let p = theme::palette(ui.ctx());
                    egui::Frame::new()
                        .corner_radius(16)
                        .inner_margin(4)
                        .fill(p.card)
                        .stroke((1., p.border))
                        .show(ui, |ui| {
                            controls::icon_button(ui, Icon::ArrowDown, "Jump to latest").clicked()
                        })
                        .inner
                });
            if response.inner {
                if let Some(id) = self.held_focus {
                    ui.memory_mut(|m| m.request_focus(id));
                }
                return true;
            }
        }
        false
    }
}

impl Window {
    fn bound(&mut self, turns: &mut Vec<Turn>) {
        if turns.len() > RETAINED {
            self.newer
                .push(turns.last().unwrap().number.saturating_add(1));
            turns.truncate(RETAINED);
        }
    }

    fn button(&self, ui: &mut Ui, geometry: &mut Geometry, direction: Direction) {
        let older = direction == Direction::Older;
        if self
            .paging
            .as_ref()
            .is_some_and(|load| load.direction == direction)
        {
            controls::ghost_button(
                ui,
                false,
                if older {
                    "Loading earlier turns…"
                } else {
                    "Loading newer turns…"
                },
            );
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(60));
            return;
        }
        let error = self.error.as_ref().filter(|(which, _)| *which == direction);
        let label = match (older, error.is_some()) {
            (true, true) => "Retry earlier turns",
            (false, true) => "Retry newer turns",
            (true, false) => "Earlier turns",
            (false, false) => "Newer turns",
        };
        let button = controls::ghost_button(ui, self.paging.is_none() && !geometry.blocked, label);
        if button.clicked() {
            geometry.manual = Some(direction);
        }
        if let Some((_, message)) = error {
            ui.ctx()
                .accesskit_node_builder(button.id, |node| node.set_description(message.as_str()));
            button.on_hover_text(message);
        }
    }

    fn start(&mut self, ctx: &egui::Context, store: &Store, turns: &[Turn], direction: Direction) {
        if self.paging.is_some() {
            return;
        }
        let Some((id, _)) = self.owner else {
            return;
        };
        let Some((first, last)) = turns.first().zip(turns.last()) else {
            return;
        };
        let (edge, before) = match direction {
            Direction::Older => (first.number, first.number),
            Direction::Newer => {
                let Some(&cursor) = self.newer.last() else {
                    return;
                };
                (last.number, cursor)
            }
        };
        let store = store.clone();
        self.error = None;
        self.paging = Some(Load {
            direction,
            edge,
            result: Job::start(ctx, move || {
                store.chats()?.history(id, Some(before), HISTORY_PAGE + 1)
            }),
        });
        ctx.request_repaint();
    }

    fn poll(&mut self, turns: &mut Vec<Turn>) {
        let Some(result) = self.paging.as_ref().and_then(|load| load.result.poll()) else {
            return;
        };
        let Some(load) = self.paging.take() else {
            return;
        };
        let mut page = match result {
            Ok(page) => page,
            Err(error) => {
                self.error = Some((load.direction, error.to_string()));
                return;
            }
        };
        match load.direction {
            Direction::Older => {
                if turns.first().is_none_or(|t| t.number != load.edge) {
                    return;
                }
                page.retain(|t| t.number < load.edge);
                self.older = page.len() > PAGE;
                if self.older {
                    page.remove(0);
                }
                if page.is_empty() {
                    return;
                }
                page.append(turns);
                *turns = page;
                self.bound(turns);
            }
            Direction::Newer => {
                if turns.last().is_none_or(|t| t.number != load.edge) {
                    return;
                }
                page.retain(|t| t.number > load.edge);
                self.newer.pop();
                if page.is_empty() {
                    self.gap = true;
                    return;
                }
                turns.extend(page);
                if turns.len() > RETAINED {
                    turns.drain(..turns.len() - RETAINED);
                    self.older = true;
                }
            }
        }
        self.restore = self.anchor;
    }
}

pub(super) fn marker(ui: &mut Ui) {
    let color = super::appearance::palette(ui).primary;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.;
        ui.label(RichText::new("New").strong().size(11.).color(color));
        let rect = ui
            .allocate_response(egui::vec2(ui.available_width(), 1.), egui::Sense::hover())
            .rect;
        ui.painter().hline(
            rect.x_range(),
            rect.center().y,
            (1., color.gamma_multiply(0.5)),
        );
    });
}

/// Orca's rule across the chat with its label in the middle.
pub(super) fn divider(ui: &mut Ui, label: &str) {
    let p = super::appearance::palette(ui);
    let font = egui::FontId::proportional(12.);
    let text = controls::truncated(ui, label, font, p.muted_foreground, f32::INFINITY);
    let size = egui::vec2(ui.available_width(), text.size().y + 16.);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, label));
    let at = egui::Align2::CENTER_CENTER.anchor_size(rect.center(), text.size());
    for x in [
        rect.left()..=at.left() - 12.,
        at.right() + 12.0..=rect.right(),
    ] {
        ui.painter().hline(x, rect.center().y, (1., p.border));
    }
    ui.painter().galley(at.min, text, p.muted_foreground);
}

pub(super) fn timestamp(ui: &mut Ui, ms: u64, now: &jiff::Zoned) {
    if let Some((short, full)) = local_time(ms, now) {
        ui.label(RichText::new(short).size(11.).weak())
            .on_hover_text(&full);
    }
}

/// A time as short as it can be told here today, and in full.
pub(crate) fn moment(ms: u64) -> Option<(String, String)> {
    local_time(ms, &jiff::Zoned::now())
}

pub(super) fn local_time(ms: u64, now: &jiff::Zoned) -> Option<(String, String)> {
    let stamp = jiff::Timestamp::from_millisecond(ms.try_into().ok()?).ok()?;
    let when = stamp.to_zoned(now.time_zone().clone());
    let pattern = if when.date() == now.date() {
        "%H:%M"
    } else if now.date().yesterday().ok() == Some(when.date()) {
        "Yesterday %H:%M"
    } else if when.year() == now.year() {
        "%b %-d, %H:%M"
    } else {
        "%b %-d, %Y, %H:%M"
    };
    Some((
        when.strftime(pattern).to_string(),
        when.strftime("%A, %B %-d, %Y, %H:%M:%S %:z").to_string(),
    ))
}

#[cfg(test)]
pub(super) mod tests;
