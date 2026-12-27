//! Word wrap of the source editor. Without it a line stays one row however long it is, and
//! the pane scrolls sideways while the line numbers stay where they are.
use super::{Margin, Rangef, Rect, Sense, Ui, egui, text_layout::Layout, vec2};
use egui::{
    Event, Id, Key,
    text::{CCursor, CCursorRange},
    text_edit::TextEditOutput,
    text_selection::TextCursorState,
};

/// What stays in view on either side of the cursor, as in Monaco.
const ROOM: f32 = 30.;
/// The most room for line numbers: a margin of egui is no wider than 127 points.
pub(super) const GUTTER: f32 = 115.;

pub(super) struct WordWrap {
    pub on: bool,
    pub margin: Margin,
    pane: Rect,
    /// Where lines begin that are not scrolled sideways. What stands beside them stays there.
    pub edge: f32,
    /// Keeps the scroll offset of `editor_view::scroll`.
    scroll: Id,
    /// The text or its margin is pressed, and the pointer moved on since.
    pressed: bool,
    dragged: bool,
    /// How much further the pane has to scroll sideways.
    sideways: f32,
    /// How far down the line at the top is, once lines begin or cease to be wrapped, or the
    /// text has another size.
    top: Option<f32>,
    /// How much wider the text has become with that.
    wider: f32,
}

/// The row at the top of the pane, and what its place depends on.
#[derive(Clone, Copy)]
struct Top {
    wrapped: bool,
    /// The height of a row, and the width of a digit in it.
    text: [f32; 2],
    /// The first character of the row, and how far down it is.
    index: usize,
    y: f32,
}

impl WordWrap {
    /// `ui` is where the pane is about to be drawn, `left` the width of another text beside the
    /// editor's, and `gutter` that of the line numbers.
    pub fn new(ui: &Ui, scroll: Id, on: bool, left: f32, gutter: f32) -> Self {
        let pane = ui.available_rect_before_wrap();
        let margin = Margin {
            // `GUTTER` is as much as fits here.
            left: (12.0 + gutter) as i8,
            // Beyond a line that is not wrapped there is room for a fold's marker and the scroll bar.
            right: if on { 12 } else { 36 },
            top: 8,
            bottom: 8,
        };
        // A trackpad is never moved quite straight. Like Monaco, go the way it moves most.
        if !on && ui.rect_contains_pointer(pane) {
            ui.input_mut(|i| {
                let delta = &mut i.smooth_scroll_delta;
                if delta.x.abs() > delta.y.abs() {
                    delta.y = 0.;
                } else {
                    delta.x = 0.;
                }
            });
        }
        Self {
            on,
            margin,
            pane,
            edge: pane.left() + left + f32::from(margin.left),
            scroll,
            pressed: false,
            dragged: false,
            sideways: 0.,
            top: None,
            wider: 1.,
        }
    }

    /// egui lets what a pane holds reach a little over its edges, where wrapped lines never are.
    pub fn clip_pane(&self, parent: &mut Ui) {
        if !self.on {
            let mut clip = parent.clip_rect();
            clip.min.x = clip.left().max(self.pane.left());
            clip.max.x = clip.right().min(self.pane.right());
            parent.set_clip_rect(clip);
        }
    }

    /// Where the text is painted: it goes out of sight at the line numbers.
    pub fn clip(&self, mut clip: Rect) -> Rect {
        if !self.on {
            clip.min.x = (self.edge - 1.).min(clip.right()).max(clip.left());
        }
        clip
    }

    /// `ui` holds the field `output` tells of, with the whole pane in its clip rectangle.
    pub fn drawn(&mut self, ui: &Ui, output: &mut TextEditOutput, laid: &Layout) {
        self.pressed = output.response.interact_pointer_pos().is_some();
        self.dragged = output.response.dragged();
        if self.on {
            // A pane too narrow for any text scrolls it together with the numbers.
            self.edge = output.galley_pos.x;
        } else {
            self.press_beside(ui, output);
        }
        // The list of an input method opens at this rectangle, not at the cursor's. That of the
        // field is as large as the text and may begin far above or to the left of the window.
        let focused = output.response.has_focus();
        ui.output_mut(|o| {
            if let Some(ime) = o.ime.as_mut().filter(|_| focused) {
                ime.rect = ime.cursor_rect;
            }
        });
        self.keep_top(ui, output, laid);
    }

    /// A press beside a line takes it from its beginning, as the field's own margin does
    /// while that is in view.
    fn press_beside(&mut self, ui: &Ui, output: &mut TextEditOutput) {
        let beside = ui.clip_rect().with_max_x(self.edge - 1.);
        // Tab has nothing to stop at.
        let sense = Sense::CLICK | Sense::DRAG;
        let beside = ui.interact(beside, self.scroll.with("beside"), sense);
        // A right press opens the menu of the number and leaves the cursor where it is.
        let other = ui.input(|i| i.pointer.secondary_down());
        let Some(at) = beside.interact_pointer_pos().filter(|_| !other) else {
            return;
        };
        let dragged = beside.dragged();
        self.pressed = true;
        self.dragged |= dragged;
        let at = vec2(0., at.y - output.galley_pos.y);
        let at = output.galley.cursor_from_pos(at);
        let state = &mut output.state;
        if state
            .cursor
            .pointer_interaction(ui, &beside, at, &output.galley, dragged)
        {
            state.clone().store(ui.ctx(), output.response.id);
            output.response.request_focus();
        }
    }

    /// Notes the row at the top, and finds it again when the lines were wrapped otherwise or
    /// have another height.
    fn keep_top(&mut self, ui: &Ui, output: &TextEditOutput, laid: &Layout) {
        let (galley, id) = (&output.galley, self.scroll.with("top"));
        let font = egui::TextStyle::Monospace.resolve(ui.style());
        let text = [
            laid.row_height(),
            ui.fonts(|fonts| fonts.glyph_width(&font, '0')),
        ];
        let before = ui.data(|d| d.get_temp::<Top>(id));
        if let Some(before) = before
            && (before.wrapped != self.on || before.text != text)
        {
            self.wider = text[1] / before.text[1].max(0.1);
            let at = CCursor {
                index: before.index,
                prefer_next_row: true,
            };
            let scrolled = self.pane.top() - ui.max_rect().top();
            let end = ui.min_rect().height() - self.pane.height();
            let top = scrolled + galley.pos_from_cursor(at).top() - before.y;
            self.top = Some(top.min(end).max(0.));
        }
        let top = self.pane.top() - output.galley_pos.y;
        let row = galley.rows.partition_point(|row| row.max_y() <= top);
        let row = row.min(galley.rows.len() - 1);
        let first = Top {
            wrapped: self.on,
            text,
            index: laid.start(row).char,
            y: galley.rows[row].min_y(),
        };
        ui.data_mut(|d| d.insert_temp(id, first));
    }

    /// Keeps the cursor in view once it moved from `before`, or when `asked` to for a fold that
    /// opened, a key of `typing` or a bracket jump, even one without a partner. `ui` is what the
    /// pane scrolls.
    pub fn follow(
        &mut self,
        ui: &Ui,
        output: &TextEditOutput,
        before: Option<CCursorRange>,
        asked: bool,
    ) {
        let Some(range) = output.state.cursor.char_range() else {
            return;
        };
        let moved = before.is_some_and(|before| {
            let before = TextCursorState::from(before);
            before.char_range() != Some(range) && before.range(&output.galley) != Some(range)
        });
        // Home at the beginning of a line moves nothing, but whoever scrolled away wants to see it.
        let key = output.response.has_focus()
            && ui.input(|i| {
                i.events.iter().any(|event| {
                    use Key::{ArrowDown, ArrowLeft, ArrowRight, ArrowUp, End, Home};
                    matches!(
                        event,
                        Event::Key {
                            key: ArrowDown | ArrowLeft | ArrowRight | ArrowUp | End | Home,
                            pressed: true,
                            ..
                        }
                    )
                })
            });
        let typed = output.response.changed() || (moved || key) && !self.pressed;
        let clicked = self.pressed && (moved || ui.input(|i| i.pointer.any_pressed()));
        // The menu of a right press opens over the text that is there now.
        let pointed = (clicked || self.dragged) && !ui.input(|i| i.pointer.secondary_down());
        if !asked && (self.on || !typed && !pointed) {
            return;
        }
        let at = output.galley.pos_from_cursor(range.primary);
        let at = at.translate(output.galley_pos.to_vec2());
        // egui has set a target of its own for a key, but takes the line numbers for free room.
        if asked || typed {
            self.scroll_to_row(ui, at.y_range().expand(4.));
        }
        self.sideways = if self.dragged {
            self.drag(ui)
        } else {
            // A press moves the text no more than it must: a second one is for the same word.
            self.missing(ui, at.x_range(), if self.pressed { 1. } else { ROOM })
        };
    }

    /// While text is selected, the pane goes where the pointer is: the further beyond the edge,
    /// the faster. The cursor may meanwhile stand at the end of a short line.
    fn drag(&self, ui: &Ui) -> f32 {
        let (at, time) = ui.input(|i| (i.pointer.interact_pos(), i.stable_dt.min(0.1)));
        let at = at.map_or(0., |at| self.missing(ui, Rangef::point(at.x), ROOM));
        let rest = ui.min_rect().right() - ui.clip_rect().right();
        (at * 10. * time).min(rest.max(0.))
    }

    /// Shows a place in the middle of the pane, but sideways no further than it takes.
    pub fn reveal(&mut self, ui: &Ui, from: Rect, to: Rect) {
        // A place as high as the pane instead of an `Align`: that would hold for both ways, and
        // sideways a rounding error is enough for egui to go back to where the pane was.
        let half = ui.clip_rect().height() / 2. - ui.spacing().item_spacing.y;
        self.scroll_to_row(ui, Rangef::point(from.center().y).expand(half));
        let same = from.top() == to.top();
        let end = if same { to.right() } else { from.right() };
        self.sideways = self.missing(ui, Rangef::new(from.left(), end), ROOM);
    }

    fn scroll_to_row(&self, ui: &Ui, place: Rangef) {
        // For egui this is in view however far the pane is scrolled.
        let still = Rangef::point(ui.clip_rect().center().x);
        ui.scroll_to_rect(Rect::from_x_y_ranges(still, place), None);
    }

    /// How far to scroll sideways to have a place in view with some room beside it. Where it
    /// is too wide for that, its beginning counts.
    fn missing(&self, ui: &Ui, place: Rangef, room: f32) -> f32 {
        if self.on {
            return 0.;
        }
        let view = Rangef::new(self.edge, ui.clip_rect().right());
        // Beside long numbers there may be less than that.
        let view = view.shrink(room.min(view.span() / 2.));
        let right = (place.max - view.max).max(0.);
        right.min(place.min - view.min)
    }

    /// Scrolls the pane, which `editor_view::scroll` has drawn.
    pub fn finish(self, ui: &Ui) {
        let moved = ui.data_mut(|d| {
            let offset = d.get_temp_mut_or_default::<egui::Vec2>(self.scroll);
            let before = *offset;
            let left = if self.on && self.top.is_some() {
                0.
            } else {
                (before.x * self.wider + self.sideways).max(0.)
            };
            *offset = vec2(left, self.top.unwrap_or(before.y));
            *offset != before
        });
        if self.top.is_some() {
            ui.ctx()
                .request_discard("lines are wrapped otherwise or have another height");
        }
        if moved {
            ui.ctx().request_repaint();
        }
    }
}
