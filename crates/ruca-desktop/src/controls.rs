//! Controls shared by the shell regions: ghost icon buttons, list rows, bars and quiet buttons.

use crate::icons::{self, Icon};
use crate::motion;
use crate::theme::{self, RADIUS};
use eframe::egui::{
    self, Color32, FontId, Frame, Galley, Id, Pos2, Rect, Response, Sense, Stroke, Ui, WidgetInfo,
    WidgetType, text::LayoutJob, vec2,
};
use std::sync::Arc;

mod emoji;
mod room;
pub(crate) mod spoken;
pub use emoji::emoji_picker;
pub use room::{
    button_width, chooser_width, limit, menu_entries, part, row_for, staying, toolbar_rows, within,
};
pub(crate) use spoken::{say_loading, say_row};

/// An IME may report its closing key before or in the same frame as
/// Commit. Do not let that key submit the entry or dismiss its container.
pub(crate) fn ime_navigation(ui: &Ui, composing: &mut bool, owns_keyboard: bool) -> bool {
    if owns_keyboard {
        crate::text_menu::enter_acts(ui.ctx());
    }
    ui.input_mut(|input| {
        let mut owned = *composing;
        for event in &input.events {
            if let egui::Event::Ime(ime) = event {
                match ime {
                    egui::ImeEvent::Preedit(text) => *composing = owns_keyboard && !text.is_empty(),
                    egui::ImeEvent::Commit(_) => {
                        owned = true;
                        *composing = false;
                    }
                    egui::ImeEvent::Disabled => *composing = false,
                    egui::ImeEvent::Enabled => (),
                }
                owned |= *composing;
            }
        }
        if owned && owns_keyboard {
            for key in [egui::Key::Escape, egui::Key::Enter] {
                input.consume_key(egui::Modifiers::NONE, key);
            }
        }
        owned
    })
}

/// Whether `text` has stayed the same for a moment, so that a screen reader is to say it.
fn settled(ui: &Ui, id: Id, text: &str) -> bool {
    let now = ui.input(|i| i.time);
    let since = ui.data_mut(|d| {
        let said = d.get_temp_mut_or_insert_with(id, || (String::new(), now));
        if said.0 != text {
            *said = (text.to_owned(), now);
        }
        said.1
    });
    let wait = 0.5 - (now - since);
    if wait > 0. {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(wait));
    }
    wait <= 0.
}

/// Has a screen reader say what a label shows, too, once it has stayed the same for a moment.
pub(crate) fn say_label(label: &Response, ui: &Ui, text: &str) {
    let settled = settled(ui, label.id, text);
    if text.is_empty() {
        return;
    }
    ui.ctx().accesskit_node_builder(label.id, |node| {
        if settled {
            node.set_live(egui::accesskit::Live::Polite);
        } else {
            // On Linux a label is said as it comes or gets another text, not as it turns live.
            node.set_hidden();
        }
    });
}

/// Says `text` to a screen reader, once it has stayed the same for a moment. Tells whether it has.
pub(crate) fn say(ui: &Ui, id: Id, text: &str) -> bool {
    let settled = settled(ui, id, text);
    ui.interact(
        Rect::from_min_size(ui.cursor().min, vec2(0., 0.)),
        id,
        Sense::hover(),
    );
    ui.ctx().accesskit_node_builder(id, |node| {
        node.set_role(egui::accesskit::Role::Label);
        node.set_live(egui::accesskit::Live::Polite);
        if settled {
            node.set_value(text);
        }
    });
    settled
}

/// egui normally surrenders text focus on Escape before widgets see events.
/// Keep the pending replacement range intact until the IME commits it.
pub(crate) fn keep_ime_focus(field: &Response, composing: bool) {
    if composing && field.has_focus() {
        field.ctx.memory_mut(|m| {
            m.set_focus_lock_filter(
                field.id,
                egui::EventFilter {
                    escape: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    tab: true,
                },
            )
        });
    }
}

/// A name typed on one line, which Enter saves and Escape gives up: not the Enter or Escape that
/// an input method ends a syllable with. `salt` takes the place of the field's own.
pub(crate) fn name_edit<'t>(
    salt: impl std::hash::Hash,
    edit: egui::TextEdit<'t>,
) -> impl egui::Widget {
    let salt = Id::new(salt);
    move |ui: &mut Ui| {
        let id = ui.make_persistent_id(salt);
        let owns = ui.memory(|m| m.has_focus(id));
        let kept = id.with("composing");
        let mut composing = owns && ui.data(|data| data.get_temp(kept)).unwrap_or(false);
        ime_navigation(ui, &mut composing, owns);
        ui.data_mut(|data| data.insert_temp(kept, composing));
        let field = ui.add(edit.id(id));
        keep_ime_focus(&field, composing);
        field
    }
}

/// Names a control that says nothing itself, for a screen reader.
pub fn name(response: &Response, name: &str) {
    response
        .ctx
        .accesskit_node_builder(response.id, |node| node.set_label(name));
}

/// Text or a card that is clicked: a screen reader would call it plain text. `does` is what the
/// eye learns from its tooltip.
pub fn name_button(response: &Response, name: &str, does: &str) {
    response.ctx.accesskit_node_builder(response.id, |node| {
        node.set_role(egui::accesskit::Role::Button);
        node.set_label(name);
        node.set_description(does);
        node.clear_value();
    });
}

/// Draws the controls that `label` stands beside, and has it name each field, slider and combo
/// box among them that has no name.
pub fn labelled<R>(ui: &mut Ui, label: egui::Id, draw: impl FnOnce(&mut Ui) -> R) -> R {
    use egui::accesskit::Role;
    let (ctx, layer) = (ui.ctx().clone(), ui.layer_id());
    let before = ctx.viewport(|v| v.this_pass.widgets.get_layer(layer).count());
    let drawn = draw(ui);
    let nameless: Vec<egui::Id> = ctx.viewport(|v| {
        let nodes = v.this_pass.accesskit_state.as_ref().map(|s| &s.nodes);
        let new = v.this_pass.widgets.get_layer(layer).skip(before);
        new.map(|w| w.id)
            .filter(|id| {
                nodes.and_then(|nodes| nodes.get(id)).is_some_and(|node| {
                    let field = matches!(
                        node.role(),
                        Role::TextInput
                            | Role::ComboBox
                            | Role::Slider
                            | Role::SpinButton
                            | Role::ColorWell
                    );
                    field && node.label().is_none_or(str::is_empty) && node.labelled_by().is_empty()
                })
            })
            .collect()
    });
    for id in nameless {
        ctx.accesskit_node_builder(id, |node| name_from(node, label));
    }
    drawn
}

/// `labelled_by` for a combo box, whose own empty name would win over it.
pub fn label_combo(combo: &Response, label: Id) {
    combo
        .ctx
        .accesskit_node_builder(combo.id, |node| name_from(node, label));
}

fn name_from(node: &mut egui::accesskit::Node, label: Id) {
    node.clear_label();
    node.push_labelled_by(egui::accesskit::NodeId(label.value()));
}

/// A region frame with no margin: bars and lists own their padding.
pub fn surface(fill: Color32) -> Frame {
    Frame::new().fill(fill)
}

/// Orca's E′ pane card: a rounded surface on the shell frame, with a hairline edge that is
/// transparent where the card stands alone.
pub fn card(fill: Color32, edge: Color32) -> Frame {
    Frame::new()
        .fill(fill)
        .stroke((1.0, edge))
        .corner_radius(theme::CARD_RADIUS)
}

/// Rounds what was drawn in a [`card`]: egui clips to rectangles only, so a toolbar or a page
/// that fills the card covers its corners. The frame goes over them, then the edge again.
pub fn round_card(ui: &Ui, card: Rect, edge: Color32) {
    let frame = theme::palette(ui.ctx()).frame();
    let painter = ui.painter().with_clip_rect(card);
    // Wide enough to reach a corner from its arc.
    let reach = f32::from(theme::CARD_RADIUS) / 2.0;
    painter.rect_stroke(
        card,
        theme::CARD_RADIUS,
        (reach, frame),
        egui::StrokeKind::Outside,
    );
    painter.rect_stroke(
        card,
        theme::CARD_RADIUS,
        (1.0, edge),
        egui::StrokeKind::Inside,
    );
}

/// Shows a resizable panel with `hover` and `press` as the line on its edge, where egui
/// draws the hovered and pressed strokes of the `Ui` the panel is in: Orca's dividers have a
/// cue of their own, or none. `show` gets that `Ui` and a call that gives the panel's
/// contents their style back.
pub fn panel_edge<R>(
    ui: &mut Ui,
    hover: Stroke,
    press: Stroke,
    show: impl FnOnce(&mut Ui, &dyn Fn(&mut Ui)) -> R,
) -> R {
    let style = ui.style().clone();
    let widgets = &mut ui.visuals_mut().widgets;
    widgets.hovered.fg_stroke = hover;
    widgets.active.fg_stroke = press;
    let out = show(ui, &|ui: &mut Ui| ui.set_style(style.clone()));
    ui.set_style(style);
    out
}

/// [`panel_edge`] with no line, for a panel at the top level, which takes the context's
/// style: Orca's sidebars resize with only the cursor for a cue.
pub fn quiet_top_edge<R>(ctx: &egui::Context, show: impl FnOnce(&dyn Fn(&mut Ui)) -> R) -> R {
    let style = ctx.style();
    ctx.style_mut(|s| {
        s.visuals.widgets.hovered.fg_stroke = Stroke::NONE;
        s.visuals.widgets.active.fg_stroke = Stroke::NONE;
    });
    let given_back = std::cell::Cell::new(false);
    let out = show(&|ui: &mut Ui| {
        ctx.set_style(style.clone());
        ui.set_style(style.clone());
        given_back.set(true);
    });
    // Only for a panel whose contents never ran: one that got its style back keeps what its
    // contents have made of the context's since.
    if !given_back.get() {
        ctx.set_style(style);
    }
    out
}

/// The handle egui gives a resizable panel, as this frame left it: it keys it by the
/// panel's id.
pub fn panel_handle(ctx: &egui::Context, panel: egui::Id) -> Option<Response> {
    ctx.read_response(panel.with("__resize"))
}

/// Orca's `--divider-hover-delay`: a pointer crossing a gutter does not light it up.
const HANDLE_DELAY: f64 = 0.2;

/// The band and the line of Orca's drag handle design D on `gutter`, 10pt and 2pt across
/// it, both centred, as long as it is. `across` is a gutter running left to right.
pub fn handle_band(gutter: Rect, across: bool) -> (Rect, Rect) {
    let middle = gutter.center();
    let span = |width: f32| {
        if across {
            Rect::from_x_y_ranges(
                gutter.x_range(),
                middle.y - width / 2.0..=middle.y + width / 2.0,
            )
        } else {
            Rect::from_x_y_ranges(
                middle.x - width / 2.0..=middle.x + width / 2.0,
                gutter.y_range(),
            )
        }
    };
    (span(10.0), span(2.0))
}

/// Orca's drag handle design D on the gutter between two cards: nothing at rest; under a
/// pointer resting there 200ms, or at once while `handle` is dragged or has the keyboard, the
/// band with 4pt corners and its line, fading in and out over 120ms.
pub fn gutter_handle(ui: &Ui, handle: &Response, gutter: Rect, across: bool) {
    let ctx = ui.ctx();
    let id = handle.id.with("design-d");
    let now = ctx.input(|i| i.time);
    let since = ctx.data_mut(|d| {
        let since = d.get_temp_mut_or_default::<Option<f64>>(id);
        // A drag counts as a rest, so a pointer still there after it keeps the band.
        *since = if handle.dragged() {
            Some(now - HANDLE_DELAY)
        } else if handle.hovered() {
            Some(since.unwrap_or(now))
        } else {
            None
        };
        *since
    });
    let rested = handle.has_focus() || since.is_some_and(|since| now - since >= HANDLE_DELAY);
    if let Some(since) = since
        && !rested
    {
        ctx.request_repaint_after_secs((since + HANDLE_DELAY - now) as f32);
    }
    let shown = if handle.dragged() {
        ctx.animate_bool_with_time(id, true, 0.0)
    } else {
        let time = motion::time(ctx, 0.12);
        ctx.animate_bool_with_time_and_easing(id, rested, time, egui::emath::easing::quadratic_out)
    };
    if shown > 0.0 {
        let p = theme::palette(ctx);
        let (band_fill, line_fill) = p.divider_band();
        let (band, line) = handle_band(gutter, across);
        ui.painter()
            .rect_filled(band, 4, band_fill.gamma_multiply(shown));
        ui.painter()
            .rect_filled(line, 0, line_fill.gamma_multiply(shown));
    }
}

/// Orca's keys on the resize handle that has the keyboard, where egui already gives every
/// panel's handle a tab stop: `keys` make `value` smaller or larger by the first of `steps`,
/// by the second with Shift, and Home and End take it to the ends of `range`. A press of the
/// pointer gives the keyboard up.
pub fn resize_key(
    ctx: &egui::Context,
    handle: &Response,
    label: &str,
    keys: [egui::Key; 2],
    value: f32,
    steps: [f32; 2],
    range: std::ops::RangeInclusive<f32>,
) -> Option<f32> {
    crate::focus::takes_keys(handle);
    ctx.accesskit_node_builder(handle.id, |node| {
        node.set_role(egui::accesskit::Role::Splitter);
        node.set_label(label);
    });
    if !handle.has_focus() {
        return None;
    }
    if handle.dragged() {
        handle.surrender_focus();
        return None;
    }
    let arrows = egui::EventFilter {
        horizontal_arrows: true,
        vertical_arrows: true,
        ..Default::default()
    };
    ctx.memory_mut(|m| m.set_focus_lock_filter(handle.id, arrows));
    let next = ctx.input_mut(|i| {
        let held = i.modifiers;
        // Modified arrows belong to the app's shortcuts.
        if held.alt || held.ctrl || held.command {
            return None;
        }
        let step = steps[usize::from(held.shift)];
        [
            (keys[0], value - step),
            (keys[1], value + step),
            (egui::Key::Home, *range.start()),
            (egui::Key::End, *range.end()),
        ]
        .into_iter()
        .find_map(|(key, next)| i.consume_key(held, key).then_some(next))
    })?;
    let next = next.clamp(*range.start(), *range.end());
    (next != value).then_some(next)
}

/// The right edge of a column's header at `rect`, `reach` to both sides of it, which the pointer
/// and the arrow keys move. Returns the width that is asked for.
pub fn column_edge(
    ui: &Ui,
    rect: Rect,
    reach: f32,
    label: &str,
    range: std::ops::RangeInclusive<f32>,
) -> Option<f32> {
    let line = egui::pos2(rect.right(), rect.center().y);
    let gutter = Rect::from_center_size(line, egui::vec2(reach * 2.0, rect.height()));
    let handle = ui
        .interact(gutter, ui.id().with("edge"), egui::Sense::drag())
        .on_hover_and_drag_cursor(egui::CursorIcon::ResizeColumn);
    gutter_handle(ui, &handle, gutter, false);
    let keys = [egui::Key::ArrowLeft, egui::Key::ArrowRight];
    let width = rect.width();
    let typed = resize_key(ui.ctx(), &handle, label, keys, width, [8.0, 40.0], range);
    if typed.is_some() || !handle.dragged_by(egui::PointerButton::Primary) {
        return typed;
    }
    let pointer = handle.interact_pointer_pos()?.x;
    // The edge keeps its distance to the pointer.
    let grip = handle.id.with("grip");
    if handle.drag_started() {
        ui.data_mut(|d| d.insert_temp(grip, rect.right() - pointer));
    }
    let grip = ui.data(|d| d.get_temp::<f32>(grip)).unwrap_or_default();
    Some(pointer + grip - rect.left())
}

/// How open one of Orca's animated disclosures is, 0 to 1: it opens over 200ms and closes
/// over 180ms, with `easing`.
pub fn fold(ctx: &egui::Context, id: egui::Id, open: bool, easing: fn(f32) -> f32) -> f32 {
    let time = motion::time(ctx, if open { 0.2 } else { 0.18 });
    ctx.animate_bool_with_time_and_easing(id, open, time, easing)
}

/// Tells a screen reader that a row opens and closes what is under it. It is no switch, which a
/// list row that is not the current one is taken for.
pub fn folds(row: &Response, open: bool) {
    row.ctx.accesskit_node_builder(row.id, |node| {
        node.clear_toggled();
        node.set_expanded(open);
    });
}

/// An egui collapsing section, told apart by `salt`, with the timing of [`fold`]. egui reads its
/// time from the context's style, which hover and pop-ups share, before it draws the body: the
/// style is changed for the header alone.
pub fn section<R>(
    ui: &mut Ui,
    header: egui::CollapsingHeader,
    salt: impl std::hash::Hash,
    add_body: impl FnOnce(&mut Ui) -> R,
) -> egui::CollapsingResponse<R> {
    let ctx = ui.ctx().clone();
    let key = ui.id().with(&salt).with("section-open");
    let open = ctx.data(|d| d.get_temp(key)).unwrap_or(false);
    let shared = ctx.style().animation_time;
    let restore = || ctx.style_mut(|s| s.animation_time = shared);
    let time = motion::time(&ctx, if open { 0.2 } else { 0.18 });
    ctx.style_mut(|s| s.animation_time = time);
    let shown = header.id_salt(&salt).show(ui, |ui| {
        restore();
        add_body(ui)
    });
    restore();
    // The header owns its state, under an id of its own.
    let state = egui::collapsing_header::CollapsingState::load(&ctx, shown.header_response.id);
    let open = state.is_some_and(|s| s.is_open());
    ctx.data_mut(|d| d.insert_temp(key, open));
    folds(&shown.header_response, open);
    shown
}

pub fn hairline_below(ui: &Ui, rect: Rect) {
    let p = theme::palette(ui.ctx());
    ui.painter()
        .hline(rect.x_range(), rect.bottom() - 0.5, p.hairline());
}

/// One line laid out to at most `max_width`, with the overflow elided.
pub fn truncated(ui: &Ui, text: &str, font: FontId, color: Color32, max_width: f32) -> Arc<Galley> {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping {
        max_width: max_width.max(0.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    ui.fonts(|fonts| fonts.layout_job(job))
}

/// Paints one elided line whose vertical center is `left_center.y`; returns the width it used.
pub fn text(
    ui: &Ui,
    left_center: Pos2,
    max_width: f32,
    text: &str,
    font: FontId,
    color: Color32,
) -> f32 {
    let galley = truncated(ui, text, font, color, max_width);
    let size = galley.size();
    ui.painter().galley(
        egui::pos2(left_center.x, left_center.y - size.y / 2.0),
        galley,
        color,
    );
    size.x
}

/// The rule between two rows of a settings group. The first row has none above it.
pub fn rule(ui: &mut Ui) {
    if ui.min_rect().height() > 0.0 {
        let ink = theme::palette(ui.ctx()).hairline();
        ui.add_space(2.0);
        ui.painter()
            .hline(ui.max_rect().x_range(), ui.cursor().top(), ink);
        ui.add_space(4.0);
    }
}

/// Orca's settings switch row: a rule over it, the setting's name on the left and its switch
/// on the right.
pub fn switch_row(ui: &mut Ui, on: &mut bool, label: &str) -> Response {
    let p = theme::palette(ui.ctx());
    rule(ui);
    let (rect, mut response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    let ink = if ui.is_enabled() {
        p.foreground
    } else {
        p.foreground.gamma_multiply(0.5)
    };
    text(
        ui,
        egui::pos2(rect.left(), rect.center().y),
        rect.width() - 52.0,
        label,
        theme::sans(14.0),
        ink,
    );
    let track = Rect::from_center_size(egui::pos2(rect.right() - 16.0, rect.center().y), SWITCH);
    switch_track(ui, &response, track, *on, label);
    response
}

const SWITCH: egui::Vec2 = vec2(32.0, 18.0);

/// Orca's switch by itself, for a row that lays out its own label.
pub fn switch(ui: &mut Ui, on: &mut bool, label: &str) -> Response {
    let (rect, mut response) = ui.allocate_exact_size(SWITCH, Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    switch_track(ui, &response, rect, *on, label);
    response
}

fn switch_track(ui: &Ui, response: &Response, track: Rect, on: bool, label: &str) {
    let p = theme::palette(ui.ctx());
    let ink = |color: Color32| {
        if ui.is_enabled() {
            color
        } else {
            color.gamma_multiply(0.5)
        }
    };
    let t = ui.ctx().animate_bool_responsive(response.id, on);
    let fill = if on { p.primary } else { p.input };
    ui.painter().rect_filled(track, 9.0, ink(fill));
    let x = egui::lerp(track.left() + 9.0..=track.right() - 9.0, t);
    let thumb = if on {
        p.primary_foreground
    } else {
        p.background
    };
    ui.painter()
        .circle_filled(egui::pos2(x, track.center().y), 7.0, ink(thumb));
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), on, label)
    });
}

/// The wheel beside what an agent does now. It can turn for minutes: egui's own draws the window
/// at the display's rate, and is for what is soon over.
pub fn at_work(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        let time = crate::motion::clock(ui.ctx(), std::time::Duration::from_millis(50));
        icons::spinner(
            ui.painter(),
            rect.center(),
            ui.visuals().strong_text_color(),
            time,
        );
    }
}

/// A category label: 11px uppercase with wide tracking.
pub fn category(ui: &mut Ui, label: &str) -> Response {
    let p = theme::palette(ui.ctx());
    let mut job = LayoutJob::default();
    job.append(
        &label.to_uppercase(),
        0.0,
        egui::TextFormat {
            font_id: theme::sans(11.0),
            color: p.muted_foreground,
            extra_letter_spacing: 0.55,
            ..Default::default()
        },
    );
    job.wrap.max_width = f32::INFINITY;
    let galley = ui.fonts(|fonts| fonts.layout_job(job));
    let (rect, response) = ui.allocate_exact_size(galley.size(), Sense::hover());
    ui.painter().galley(rect.min, galley, p.muted_foreground);
    response
}

fn icon_button_sized(
    ui: &mut Ui,
    icon: Icon,
    label: &str,
    tooltip: &str,
    size: f32,
    glyph: f32,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(size, size), Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, label));
    if ui.is_rect_visible(rect) {
        let mut p = theme::palette(ui.ctx());
        // A pane (such as a chat matching the terminal) may be painted
        // with a different foreground than the surrounding window.
        if let Some(ink) = ui.visuals().override_text_color {
            p.foreground = ink;
            p.muted_foreground = ui.visuals().weak_text_color();
        }
        let hot = enabled && (response.hovered() || response.has_focus());
        if hot {
            ui.painter().rect_filled(rect, 4, p.wash(0.1));
        }
        let color = if !enabled {
            p.muted_foreground.gamma_multiply(0.45)
        } else if hot {
            p.foreground
        } else {
            p.muted_foreground
        };
        icons::paint(
            ui.painter(),
            Rect::from_center_size(rect.center(), vec2(glyph, glyph)),
            icon,
            color,
        );
    }
    // The tooltip names the control; an icon alone is not a label.
    response.on_hover_text(tooltip)
}

/// Lets the empty part of a top bar move the window and maximize it on a double click, as a
/// title bar does. Called before the bar's widgets, which sit on top and take their clicks.
pub fn window_drag(ui: &Ui) {
    let response = ui.interact(
        ui.max_rect(),
        ui.id().with("window-drag"),
        // Not a stop for the keyboard.
        Sense::CLICK | Sense::DRAG,
    );
    if response.drag_started_by(egui::PointerButton::Primary) {
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
    }
    if response.double_clicked() {
        let maximized = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
        ui.ctx()
            .send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
    }
}

/// A ghost icon button: muted until hovered, no frame.
pub fn icon_button(ui: &mut Ui, icon: Icon, label: &str) -> Response {
    icon_button_sized(ui, icon, label, label, 24.0, 16.0)
}

/// An icon button whose tooltip says more than its name, such as its keys.
pub fn icon_button_tip(ui: &mut Ui, icon: Icon, label: &str, tooltip: &str) -> Response {
    icon_button_sized(ui, icon, label, tooltip, 24.0, 16.0)
}

/// The denser variant for rows that already carry text.
/// The text with each known `:shortcode:` turned into its emoji, as Orca's name fields do;
/// `None` when there was none.
pub fn shortcodes(text: &str) -> Option<String> {
    let mut out = String::new();
    let mut rest = text;
    let mut changed = false;
    while let Some(start) = rest.find(':') {
        let after = &rest[start + 1..];
        let Some(end) = after.find(':') else {
            break;
        };
        let code = &after[..end];
        let plausible = !code.is_empty()
            && code
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "_+-".contains(c));
        if let Some(emoji) = plausible.then(|| emojis::get_by_shortcode(code)).flatten() {
            out.push_str(&rest[..start]);
            out.push_str(emoji.as_str());
            rest = &after[end + 1..];
            changed = true;
        } else {
            // Not a code: keep the colon and look again from the next one.
            out.push_str(&rest[..=start]);
            rest = after;
        }
    }
    out.push_str(rest);
    changed.then_some(out)
}

/// A menu entry led by Orca's icon for it.
pub fn menu_item(ui: &mut Ui, icon: Icon, label: &str) -> Response {
    ui.add(menu_row(ui, icon, label))
}

/// A menu item before adding a key hint, disabled state or submenu.
pub(crate) fn menu_row(
    ui: &Ui,
    icon: Icon,
    label: impl Into<egui::WidgetText>,
) -> egui::Button<'static> {
    let color = ui.visuals().widgets.inactive.fg_stroke.color;
    egui::Button::image_and_text(icons::widget(icon, 14.0, color), label)
}

pub fn small_icon_button(ui: &mut Ui, icon: Icon, label: &str) -> Response {
    icon_button_sized(ui, icon, label, label, 20.0, 14.0)
}

/// The small icon button with a tooltip that says more than its name.
pub fn small_icon_button_tip(ui: &mut Ui, icon: Icon, label: &str, tooltip: &str) -> Response {
    icon_button_sized(ui, icon, label, tooltip, 20.0, 14.0)
}

/// Every path that a dialog asks about, in a box that scrolls when they are many.
pub fn path_list(ui: &mut Ui, paths: &[std::path::PathBuf]) {
    line_list(ui, "paths", paths, |path| path.display().to_string());
}

/// The same for lines of any kind. `id` tells two such lists of a dialog apart.
pub fn line_list<T>(ui: &mut Ui, id: &str, lines: &[T], text: impl Fn(&T) -> String) {
    let area = egui::ScrollArea::both()
        .id_salt(id)
        .auto_shrink([false, true])
        .max_height(152.0);
    let list = |ui: &mut Ui, lines: &[T]| {
        for line in lines {
            let line = egui::RichText::new(text(line)).monospace();
            ui.add(egui::Label::new(line).extend());
        }
    };
    if all_needed(ui.ctx()) {
        area.show(ui, |ui| list(ui, lines));
    } else {
        let height = ui.text_style_height(&egui::TextStyle::Monospace);
        area.show_rows(ui, height, lines.len(), |ui, rows| list(ui, &lines[rows]));
    }
}

/// A scrolling list of one button per row. There can be thousands: what is out of sight is only
/// drawn when it is needed, also while the keyboard is in the list or may come to it. A button
/// that is not drawn loses it.
pub fn button_rows<T>(
    ui: &mut Ui,
    area: egui::ScrollArea,
    rows: &[T],
    mut row: impl FnMut(&mut Ui, &T) -> Response,
) {
    let kept = ui.id().with("keyboard");
    // The row that had the keyboard, or none when a key was pressed that moves it.
    let before = ui.data(|data| data.get_temp::<Option<egui::Id>>(kept));
    let mut now = None;
    let mut draw = |ui: &mut Ui, rows: &[T]| {
        for of in rows {
            let row = row(ui, of);
            if ui.memory(|memory| memory.has_focus(row.id)) {
                now = Some(row.id);
                if before != Some(now) {
                    // With the rows beside it: an arrow key goes to what is nearest, which could
                    // be a button outside the list.
                    let near = row.rect.expand2(vec2(0.0, 1.5 * row.rect.height()));
                    let at_once = egui::style::ScrollAnimation::none();
                    ui.scroll_to_rect_animation(near, None, at_once);
                }
            }
        }
    };
    if before.is_some() || all_needed(ui.ctx()) {
        // The scope gives the buttons the same ids as `show_rows` does.
        area.show(ui, |ui| ui.scope(|ui| draw(ui, rows)));
    } else {
        let text = ui.text_style_height(&egui::TextStyle::Button);
        let height = text + 2.0 * ui.spacing().button_padding.y;
        let height = height.max(ui.spacing().interact_size.y);
        area.show_rows(ui, height, rows.len(), |ui, seen| draw(ui, &rows[seen]));
    }
    use egui::Key::{ArrowDown, ArrowUp, Tab};
    let moves = ui.input(|input| {
        [ArrowDown, ArrowUp, Tab]
            .iter()
            .any(|key| input.key_pressed(*key))
    });
    ui.data_mut(|data| match now.is_some() || moves {
        true => data.insert_temp(kept, now),
        false => data.remove::<Option<egui::Id>>(kept),
    });
}

#[derive(Clone, Copy)]
pub struct RowFill {
    pub hover: Color32,
    pub current: Color32,
}

/// Whether what is out of sight has to be drawn too: for a screen reader, which reads and
/// presses it, and for the Tab key, which goes on to it.
pub fn all_needed(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.key_pressed(egui::Key::Tab))
        || ctx
            .accesskit_node_builder(egui::accesskit_root_id(), |_| ())
            .is_some()
}

/// A full-width list row: transparent when idle, tinted on hover, filled while current.
/// The caller paints the content into the returned rect.
pub fn row(
    ui: &mut Ui,
    height: f32,
    current: bool,
    enabled: bool,
    fill: RowFill,
    label: &str,
) -> (Rect, Response) {
    let (id, rect) = ui.allocate_space(vec2(ui.available_width(), height));
    (rect, row_at(ui, id, rect, [current, enabled], fill, label))
}

/// [`row`] with its own ID. A list whose rows come and go needs one: an open menu or a drag
/// otherwise passes to the row that takes this one's place.
pub fn keyed_row(ui: &mut Ui, id: Id, height: f32, fill: RowFill, label: &str) -> (Rect, Response) {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), height));
    (rect, row_at(ui, id, rect, [false, true], fill, label))
}

pub(crate) fn row_at(
    ui: &Ui,
    id: Id,
    rect: Rect,
    [current, enabled]: [bool; 2],
    fill: RowFill,
    label: &str,
) -> Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, id, sense);
    response
        .widget_info(|| WidgetInfo::selected(WidgetType::SelectableLabel, enabled, current, label));
    if ui.is_rect_visible(rect) {
        let hot = enabled && (response.hovered() || response.has_focus());
        if current {
            ui.painter().rect_filled(rect, RADIUS, fill.current);
        } else if hot {
            ui.painter().rect_filled(rect, RADIUS, fill.hover);
        }
    }
    response
}

/// The single affirmative action of a flow.
pub fn primary_button(ui: &mut Ui, enabled: bool, label: &str) -> Response {
    row_for(ui, button_width(ui, label));
    let p = theme::palette(ui.ctx());
    ui.scope(|ui| {
        let ink = Stroke {
            width: 1.0,
            color: p.primary_foreground,
        };
        let widgets = &mut ui.visuals_mut().widgets;
        for (state, fill) in [
            (&mut widgets.inactive, p.primary),
            (
                &mut widgets.hovered,
                theme::mix(p.primary, 0.9, p.background),
            ),
            (
                &mut widgets.active,
                theme::mix(p.primary, 0.8, p.background),
            ),
        ] {
            state.weak_bg_fill = fill;
            state.bg_fill = fill;
            state.bg_stroke = Stroke::NONE;
            state.fg_stroke = ink;
        }
        // Disabled text fades with the fill, so it must start from the same ink.
        widgets.noninteractive.fg_stroke = ink;
        ui.add_enabled(enabled, egui::Button::new(label))
    })
    .inner
}

/// An action that deletes or cannot be undone. Cancel and Close are never this.
pub fn destructive_button(ui: &mut Ui, enabled: bool, label: &str) -> Response {
    row_for(ui, button_width(ui, label));
    let p = theme::palette(ui.ctx());
    ui.scope(|ui| {
        let widgets = &mut ui.visuals_mut().widgets;
        for state in [
            &mut widgets.inactive,
            &mut widgets.hovered,
            &mut widgets.active,
        ] {
            state.fg_stroke.color = p.destructive;
        }
        ui.add_enabled(enabled, egui::Button::new(label))
    })
    .inner
}

/// How a confirmation was answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Go ahead; `remember` asks not to be asked again.
    Confirm {
        remember: bool,
    },
    Cancel,
}

/// Orca's confirmation over the window: a title, what will happen, Don't ask again, and the
/// action beside Cancel. None while it waits for an answer.
pub fn confirm(
    ctx: &egui::Context,
    id: &str,
    title: &str,
    body: &str,
    action: &str,
) -> Option<Answer> {
    confirm_with(ctx, id, title, body, action, true)
}

/// [`confirm`] for a question that comes every time: without Don't ask again.
pub fn confirm_always(
    ctx: &egui::Context,
    id: &str,
    title: &str,
    body: &str,
    action: &str,
) -> Option<Answer> {
    confirm_with(ctx, id, title, body, action, false)
}

fn confirm_with(
    ctx: &egui::Context,
    id: &str,
    title: &str,
    body: &str,
    action: &str,
    can_remember: bool,
) -> Option<Answer> {
    let remember_id = egui::Id::new(("confirm-remember", id));
    let remembered = ctx.data(|d| d.get_temp::<bool>(remember_id));
    let mut remember = remembered.unwrap_or(false);
    let mut answer = None;
    let modal = egui::Modal::new(egui::Id::new(("confirm", id)))
        .frame(dialog_frame(ctx))
        .show(ctx, |ui| {
            dialog_width(ui, 400.0);
            ui.label(egui::RichText::new(title).size(16.0).strong());
            dialog_body(ui, 120.0, |ui| {
                ui.add(egui::Label::new(egui::RichText::new(body).size(13.0).weak()).wrap());
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if can_remember {
                    ui.checkbox(&mut remember, "Don't ask again");
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if destructive_button(ui, true, action).clicked() {
                        answer = Some(Answer::Confirm { remember });
                    }
                    let cancel = ghost_button(ui, true, "Cancel");
                    // As in Orca, so that Enter does not confirm by accident.
                    if remembered.is_none() {
                        cancel.request_focus();
                    }
                    if cancel.clicked() {
                        answer = Some(Answer::Cancel);
                    }
                });
            });
        });
    if answer.is_none() && modal.should_close() {
        answer = Some(Answer::Cancel);
    }
    ctx.data_mut(|d| match answer {
        Some(_) => d.remove::<bool>(remember_id),
        None => d.insert_temp(remember_id, remember),
    });
    answer
}

/// A quiet action: no fill or edge until hovered. Cancel, Close and Discard use this.
pub fn ghost_button(ui: &mut Ui, enabled: bool, label: &str) -> Response {
    row_for(ui, button_width(ui, label));
    ui.scope(|ui| {
        let widgets = &mut ui.visuals_mut().widgets;
        widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
        widgets.inactive.bg_fill = Color32::TRANSPARENT;
        for state in [
            &mut widgets.inactive,
            &mut widgets.hovered,
            &mut widgets.active,
        ] {
            state.bg_stroke = Stroke::NONE;
        }
        ui.add_enabled(enabled, egui::Button::new(label))
    })
    .inner
}

/// A two-or-more way switch for a view inside one pane.
pub fn segmented<T: Copy + PartialEq>(ui: &mut Ui, current: T, options: &[(T, &str)]) -> Option<T> {
    let wraps = ui.layout().main_wrap();
    let room = if wraps {
        ui.max_rect().width()
    } else {
        f32::INFINITY
    };
    segmented_in(ui, room, current, options)
}

/// [`segmented`] where it has `room`: with less than it needs, its ways are a menu.
pub fn segmented_in<T: Copy + PartialEq>(
    ui: &mut Ui,
    room: f32,
    current: T,
    options: &[(T, &str)],
) -> Option<T> {
    let p = theme::palette(ui.ctx());
    let mut chosen = None;
    let width: f32 = options
        .iter()
        .map(|(_, label)| {
            let ink = Color32::PLACEHOLDER;
            let label = truncated(ui, label, theme::sans(12.0), ink, f32::INFINITY);
            label.size().x + 22.0
        })
        .sum();
    if width + 2.0 > room {
        return room::choice(ui, room, current, options);
    }
    row_for(ui, width + 2.0);
    Frame::new()
        .fill(p.secondary)
        .corner_radius(RADIUS)
        .inner_margin(2)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.horizontal(|ui| {
                for &(value, label) in options {
                    let active = value == current;
                    // Placeholder ink: the state color is chosen after the hit test.
                    let galley = truncated(
                        ui,
                        label,
                        theme::sans(12.0),
                        Color32::PLACEHOLDER,
                        f32::INFINITY,
                    );
                    let (rect, response) =
                        ui.allocate_exact_size(vec2(galley.size().x + 20.0, 22.0), Sense::click());
                    response.widget_info(|| {
                        WidgetInfo::selected(WidgetType::RadioButton, true, active, label)
                    });
                    if active {
                        ui.painter().rect_filled(
                            rect,
                            RADIUS - 2,
                            if p.dark { p.accent } else { p.background },
                        );
                    }
                    if response.has_focus() {
                        let ring = Stroke::new(1.0, p.ring);
                        let inside = egui::StrokeKind::Inside;
                        ui.painter().rect_stroke(rect, RADIUS - 2, ring, inside);
                    }
                    let color = if active || response.hovered() {
                        p.foreground
                    } else {
                        p.muted_foreground
                    };
                    let size = galley.size();
                    ui.painter()
                        .galley(rect.center() - size / 2.0, galley, color);
                    if response.clicked() && !active {
                        chosen = Some(value);
                    }
                }
            });
        });
    chosen
}

/// A fixed-height bar under the tab strip or above a panel body, with a hairline below.
pub fn toolbar<R>(ui: &mut Ui, fill: Color32, add_contents: impl FnOnce(&mut Ui) -> R) -> R {
    bar(ui, theme::TOOLBAR_HEIGHT, 12.0, fill, add_contents)
}

/// A filled strip with a hairline below it.
pub fn bar<R>(
    ui: &mut Ui,
    height: f32,
    padding: f32,
    fill: Color32,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> R {
    let rect = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), height));
    ui.painter().rect_filled(rect, 0, fill);
    hairline_below(ui, rect);
    strip(ui, height, padding, add_contents)
}

/// A horizontal strip of exactly `height` whose content is vertically centered.
/// The fixed height is what makes centered and right-aligned layouts safe inside a column.
pub fn strip<R>(
    ui: &mut Ui,
    height: f32,
    padding: f32,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> R {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(vec2(padding, 0.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    add_contents(&mut child)
}

/// The frame of a blocking dialog.
pub fn dialog_frame(ctx: &egui::Context) -> Frame {
    let p = theme::palette(ctx);
    Frame::new()
        .fill(p.popover)
        .stroke(p.hairline())
        .corner_radius(12)
        .inner_margin(20)
        .shadow(ctx.style().visuals.window_shadow)
}

/// Makes a dialog `wide`, or as wide as the window leaves it with its frame and a gap around it.
pub fn dialog_width(ui: &mut Ui, wide: f32) {
    let room = ui.ctx().screen_rect().size() - vec2(64.0, 64.0);
    ui.set_width(room.x.clamp(200.0, wide));
    // A row of buttons fills the height of the frame before, also when the window got lower. More
    // than that height it must not get either, or it would fill the window.
    ui.set_max_height(room.y.min(ui.available_height()).max(0.0));
}

/// What a dialog says or asks: it scrolls where the window is too low for it. `rest` is what
/// else the dialog has, its title, its buttons and its frame, which stay in view.
pub fn dialog_body<R>(ui: &mut Ui, rest: f32, show: impl FnOnce(&mut Ui) -> R) -> R {
    let ctx = ui.ctx().clone();
    let layer = ui.layer_id().id;
    let (id, pass) = (layer.with("dialog-body"), ctx.cumulative_pass_nr());
    let last = ctx.data(|d| d.get_temp::<(u64, f32, f32)>(id));
    let last = last.filter(|(at, ..)| pass.saturating_sub(*at) <= 1);
    let whole = ctx.memory(|m| m.area_rect(layer));
    let whole = whole.map_or(0.0, |dialog| dialog.height());
    // An error can make the rest higher than it is as a rule: the frame before tells.
    let rest = last.map_or(rest, |(_, body, _)| rest.max(whole - body + 16.0));
    let room = (ctx.screen_rect().height() - rest).max(60.0);
    let mut area = egui::ScrollArea::vertical()
        .id_salt("dialog-body")
        .auto_shrink([false, true])
        .max_height(room)
        // Else it keeps to the height of the frame before, when it had less to say.
        .min_scrolled_height(room);
    if last.is_none() {
        // It says first what it is about, also when the one before was scrolled down.
        area = area.vertical_scroll_offset(0.0);
    }
    let shown = area.show(ui, show);
    let body = shown.inner_rect.height();
    ctx.data_mut(|d| d.insert_temp(id, (pass, body, whole)));
    if last.is_some_and(|last| (last.1 - body).abs() + (last.2 - whole).abs() > 0.5) {
        // The next frame finds the size and the place that go with this one.
        ctx.request_repaint();
    }
    shown.inner
}

/// Names the page that a dialog of several shows: the next one starts at its top.
pub fn dialog_page(ui: &Ui, page: impl std::hash::Hash) {
    let body = ui.layer_id().id.with("dialog-body");
    let (kept, page) = (body.with("page"), Id::new(page));
    ui.data_mut(|d| {
        if d.get_temp(kept) != Some(page) {
            d.insert_temp(kept, page);
            d.remove_temp::<(u64, f32, f32)>(body);
        }
    });
}

/// What went wrong, above the buttons of a dialog. Git can say more than there is room for.
pub fn dialog_error(ui: &mut Ui, error: &str) {
    let tall = (ui.ctx().screen_rect().height() * 0.25).max(56.0);
    egui::ScrollArea::vertical()
        .id_salt("dialog-error")
        .auto_shrink([false, true])
        .max_height(tall)
        .min_scrolled_height(tall)
        .show(ui, |ui| {
            let said = ui.colored_label(theme::palette(ui.ctx()).destructive, error);
            ui.ctx().accesskit_node_builder(said.id, |node| {
                node.set_live(egui::accesskit::Live::Assertive);
            });
        });
}

/// A row of Orca's palette: what it names, a quieter detail, the section it opens when it
/// differs from the row above, and a tag such as Current.
#[derive(Default)]
pub struct PaletteRow {
    pub title: String,
    pub detail: String,
    pub section: Option<&'static str>,
    pub tag: Option<&'static str>,
    /// What the row stands for, where its words do not tell: two folders can have one name.
    pub key: Option<Id>,
}

impl PaletteRow {
    pub fn new(title: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            detail: detail.into(),
            ..Default::default()
        }
    }

    /// The row as it is read out.
    fn words(&self) -> String {
        let parts = [&self.title, self.tag.unwrap_or_default(), &self.detail];
        let parts = parts.into_iter().filter(|part| !part.is_empty());
        parts.collect::<Vec<_>>().join(", ")
    }
}

/// The edge of the row the keys are on in a list that keeps them in its search: the fill alone
/// can hardly be told from the list in the light theme.
pub fn marked_edge(ui: &Ui, rect: Rect) {
    let edge = Stroke::new(1.0, theme::palette(ui.ctx()).ring);
    ui.painter()
        .rect_stroke(rect, RADIUS, edge, egui::StrokeKind::Inside);
}

/// Where the palette `id` keeps which row is marked, by what it stands for.
pub fn palette_mark(id: Id) -> Id {
    id.with("marked")
}

/// A modal with one text field over a short list. The arrow keys move through the rows and
/// Enter takes the marked one. `rows` gives the rows for the text as typed, and `field` draws
/// the text field with what a palette has around it. Returns the row chosen and whether the
/// palette was dismissed.
///
/// `loading` is `Some` for Orca's search dialog (Cmd+J): its list glides to each new height,
/// and while `Some(true)` with no rows yet a skeleton stands in for the rows to come.
#[allow(clippy::too_many_arguments)]
pub fn palette(
    ctx: &egui::Context,
    id: &str,
    hint: &str,
    empty: &str,
    loading: Option<bool>,
    query: &mut String,
    field: impl FnOnce(&mut Ui, egui::TextEdit<'_>) -> Response,
    rows: impl FnOnce(&str) -> Vec<PaletteRow>,
) -> (Option<usize>, bool) {
    let p = theme::palette(ctx);
    let id = egui::Id::new(id);
    let mut chosen = None;
    let modal = egui::Modal::new(id)
        .frame(dialog_frame(ctx).inner_margin(12))
        .show(ctx, |ui| {
            dialog_width(ui, 520.0);
            let field_id = id.with("query");
            let pass = ctx.cumulative_pass_nr();
            let last = ui.data(|data| data.get_temp::<(u64, bool)>(field_id));
            let opening = last.is_none_or(|(at, _)| pass.saturating_sub(at) > 1);
            let mut composing = !opening && last.is_some_and(|(_, composing)| composing);
            let owns = ui.memory(|m| {
                m.has_focus(field_id) || (m.had_focus_last_frame(field_id) && m.focused().is_none())
            });
            // A candidate-selection keystroke can arrive together with the
            // committed text. Never activate the new top match on that Enter.
            let ime = ime_navigation(ui, &mut composing, owns);
            if ime && owns {
                ui.input_mut(|i| {
                    for key in [egui::Key::ArrowUp, egui::Key::ArrowDown, egui::Key::Tab] {
                        i.consume_key(egui::Modifiers::NONE, key);
                    }
                });
            }
            if opening {
                // A menu of the page below would keep the arrow keys and Enter.
                egui::Popup::close_all(ui.ctx());
                // The cursor behind a query to begin with, not where the last one left it.
                let mut state = egui::text_edit::TextEditState::default();
                let end = egui::text::CCursor::new(query.chars().count());
                let end = egui::text::CCursorRange::one(end);
                state.cursor.set_char_range(Some(end));
                state.store(ui.ctx(), field_id);
            }
            // The keys belong to a menu that is open over the palette.
            let aside = egui::Popup::is_any_open(ui.ctx());
            // Before the field sees them: Up would put its cursor before the text.
            let [down, up] = [egui::Key::ArrowDown, egui::Key::ArrowUp]
                .map(|key| !aside && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key)));
            let edit = egui::TextEdit::singleline(query)
                .id(field_id)
                .hint_text(hint)
                .desired_width(f32::INFINITY);
            let field = field(ui, edit);
            if opening || ui.memory(|m| m.focused().is_none()) {
                field.request_focus();
            }
            keep_ime_focus(&field, composing);
            let focused = field.has_focus();
            ui.data_mut(|d| d.insert_temp(field_id, (pass, composing && focused)));
            let rows = rows(query);
            let mut keys: Vec<Id> = vec![];
            for row in &rows {
                let words = || id.with((row.section, &row.title, &row.detail));
                let mut key = row
                    .key
                    .map_or_else(words, |key| id.with((row.section, key)));
                while keys.contains(&key) {
                    key = key.with("again");
                }
                keys.push(key);
            }
            let step = usize::from(down) + rows.len().saturating_sub(1) * usize::from(up);
            // The mark starts over when the text changes. Otherwise it stays with what it was
            // on, wherever that is now: the rows can change without the user, and Enter opens
            // nothing that took the place of a row.
            let mark = palette_mark(id);
            let (marked, moved, gone) = ui.data_mut(|data| {
                let held = data.get_temp::<Id>(mark);
                let at = held.map(|held| keys.iter().position(|key| *key == held));
                let marked = data.get_temp_mut_or_default::<usize>(id);
                let before = *marked;
                let fresh = opening || field.changed();
                *marked = match at {
                    _ if fresh || rows.is_empty() => 0,
                    Some(at) => (at.unwrap_or(0) + step) % rows.len(),
                    None => (*marked + step) % rows.len(),
                };
                let marked = *marked;
                match keys.get(marked) {
                    Some(key) => data.insert_temp(mark, *key),
                    None => data.remove::<Id>(mark),
                }
                (
                    marked,
                    !fresh && marked != before,
                    !fresh && at == Some(None),
                )
            });
            let enter =
                owns && !ime && !aside && !gone && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if let Some(row) = rows.get(marked) {
                say_row(ui, id, &row.words(), marked, rows.len());
            }
            let fill = RowFill {
                hover: p.hover(p.popover),
                current: p.accent,
            };
            ui.add_space(4.0);
            ui.spacing_mut().item_spacing.y = 1.0;
            // Orca's search dialog glides to the height its rows took last frame; a dialog
            // just opened takes it at once, and so does each one when nothing is to move.
            let now = ui.input(|i| i.time);
            let pass = ui.ctx().cumulative_pass_nr();
            let glide_id = id.with("glide");
            let calm = motion::calm(ctx);
            let held = (calm || loading.is_some())
                .then(|| ui.data(|d| d.get_temp::<Glide>(glide_id)))
                .flatten()
                .filter(|glide| glide.pass + 1 >= pass);
            let height = held.map(|glide| glide.at(now));
            // The field above the list and the keys under it stay in a low window.
            let tallest = (ctx.screen_rect().height() - 130.0).clamp(60.0, LIST_HEIGHT);
            let mut area = egui::ScrollArea::vertical()
                .auto_shrink([false, true])
                .max_height(tallest);
            if let Some(height) = height {
                // Pinned both ways: egui keeps an area that scrolls at least 64pt tall.
                area = area
                    .auto_shrink(false)
                    .max_height(height)
                    .min_scrolled_height(height);
            }
            if field.changed() {
                // Back to the best match, which has the mark.
                area = area.vertical_scroll_offset(0.0);
            }
            let show = |ui: &mut Ui| {
                area.show(ui, |ui| {
                    let mut section = None;
                    for (index, palette_row) in rows.iter().enumerate() {
                        if palette_row.section.is_some() && palette_row.section != section {
                            section = palette_row.section;
                            ui.add_space(6.0);
                            ui.label(
                                egui::RichText::new(section.unwrap_or_default())
                                    .size(11.0)
                                    .color(p.muted_foreground),
                            );
                        }
                        let PaletteRow {
                            title, detail, tag, ..
                        } = palette_row;
                        // By what it stands for: a click opens the row that was pressed, if they move under it.
                        let (_, rect) = ui.allocate_space(vec2(ui.available_width(), 30.0));
                        let state = [index == marked, true];
                        let response = row_at(ui, keys[index], rect, state, fill, title);
                        if index == marked {
                            marked_edge(ui, rect);
                            if moved {
                                response.scroll_to_me(None);
                            }
                        }
                        if response.clicked() || (enter && index == marked) {
                            chosen = Some(index);
                        }
                        if !ui.is_rect_visible(rect) {
                            continue;
                        }
                        let middle = rect.center().y;
                        let mut used = text(
                            ui,
                            egui::pos2(rect.left() + 10.0, middle),
                            rect.width() * 0.6,
                            title,
                            theme::sans(13.5),
                            p.foreground,
                        );
                        if let Some(tag) = tag {
                            let chip =
                                truncated(ui, tag, theme::sans(10.5), p.muted_foreground, 120.0);
                            let size = chip.size() + vec2(10.0, 3.0);
                            let frame = Rect::from_min_size(
                                egui::pos2(rect.left() + 18.0 + used, middle - size.y / 2.0),
                                size,
                            );
                            ui.painter().rect_filled(frame, 4, p.wash(0.09));
                            ui.painter().galley(
                                frame.center() - chip.size() / 2.0,
                                chip,
                                p.muted_foreground,
                            );
                            used += size.x + 8.0;
                        }
                        text(
                            ui,
                            egui::pos2(rect.left() + 22.0 + used, middle),
                            rect.width() - used - 32.0,
                            detail,
                            theme::sans(12.0),
                            p.muted_foreground,
                        );
                        // The whole line, path and all, follows the pointer when the row cuts it short.
                        if !detail.is_empty() {
                            response.on_hover_text(format!("{title}  {detail}"));
                        }
                    }
                    if rows.is_empty() {
                        if loading == Some(true) {
                            skeleton(ui);
                        } else {
                            say_label(&nothing(ui, empty), ui, empty);
                        }
                    }
                })
            };
            // The dialog is only as tall as it was last frame: a glided height is taken
            // outright, or a growing list would creep into it a line at a time.
            let list = match height {
                Some(height) => {
                    ui.allocate_ui(vec2(ui.available_width(), height), show)
                        .inner
                }
                None => show(ui),
            };
            if calm || loading.is_some() {
                let natural = list.content_size.y.min(tallest);
                let next = match held {
                    Some(glide) if glide.to == natural => Glide { pass, ..glide },
                    Some(glide) => Glide {
                        from: if calm { natural } else { glide.at(now) },
                        to: natural,
                        start: now,
                        pass,
                    },
                    None => Glide {
                        from: natural,
                        to: natural,
                        start: now,
                        pass,
                    },
                };
                if height.is_some_and(|height| height != natural) {
                    ui.ctx().request_repaint();
                }
                ui.data_mut(|d| d.insert_temp(glide_id, next));
            }
            // Orca's key hints under the list.
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new("↑↓ Move    Enter Open    Esc Close")
                    .size(11.0)
                    .color(p.muted_foreground),
            );
        });
    (chosen, modal.should_close())
}

/// The tallest a palette's list grows before it scrolls.
const LIST_HEIGHT: f32 = 420.0;

/// Orca's search dialog list height on its way to `to`: a 150ms glide from `from`, easing
/// out, started at `start`, kept by the pass that last drew the dialog.
#[derive(Clone, Copy)]
struct Glide {
    from: f32,
    to: f32,
    start: f64,
    pass: u64,
}

impl Glide {
    fn at(&self, now: f64) -> f32 {
        let t = ((now - self.start) / 0.15).clamp(0.0, 1.0) as f32;
        // CSS's ease-out; emath's sin_out is a full sine wave in 0.32, so the quadratic.
        egui::lerp(self.from..=self.to, egui::emath::easing::quadratic_out(t))
    }
}

/// Orca's search dialog skeleton: eight rows under two section headers, quiet bars where
/// titles and details will be, and a shimmer passing over them every 1.45s.
fn skeleton(ui: &mut Ui) {
    // Each row's title and detail as shares of the row, and the section bar before it.
    const ROWS: [(f32, f32, Option<f32>); 8] = [
        (0.38, 0.18, Some(132.0)),
        (0.48, 0.22, None),
        (0.32, 0.16, None),
        (0.52, 0.20, None),
        (0.42, 0.17, Some(84.0)),
        (0.46, 0.21, None),
        (0.35, 0.15, None),
        (0.50, 0.19, None),
    ];
    let p = theme::palette(ui.ctx());
    let section_height = ui.fonts(|f| f.row_height(&theme::sans(11.0)));
    let mut bars = vec![];
    let mut whole = Rect::NOTHING;
    for (title, detail, section) in ROWS {
        if let Some(width) = section {
            ui.add_space(6.0);
            let (rect, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), section_height), Sense::hover());
            let bar = Rect::from_min_size(rect.left_center() - vec2(0.0, 4.5), vec2(width, 9.0));
            bars.push((bar, 3, 1.0));
            whole = whole.union(rect);
        }
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
        whole = whole.union(rect);
        let chip = if rect.width() >= 235. { 52. } else { 0. };
        let room = (rect.width() - 48. - chip).max(0.);
        ui.painter()
            .circle_filled(rect.left_center() + vec2(15., 0.), 5., p.wash(0.08));
        if chip > 0. {
            bars.push((
                Rect::from_min_size(rect.right_center() - vec2(chip + 8., 8.), vec2(chip, 16.)),
                8,
                0.85,
            ));
        }
        let left = rect.left_center() + vec2(30.0, 0.0);
        let title = Rect::from_min_size(left - vec2(0.0, 6.0), vec2(room * title, 12.0));
        let detail = Rect::from_min_size(
            title.right_center() + vec2(12.0, -5.0),
            vec2(room * detail, 10.0),
        );
        bars.extend([(title, 4, 1.0), (detail, 4, 0.65)]);
    }
    // Orca's shimmer runs from a bar's width before each bar to one past it, easing in and out.
    // Standing still, it is out of every bar.
    let time = motion::clock(ui.ctx(), std::time::Duration::ZERO);
    let sweep = egui::emath::easing::quadratic_in_out((time % 1.45 / 1.45) as f32);
    let tint = p.wash(0.07);
    for (bar, radius, opacity) in bars {
        let tint = tint.gamma_multiply(opacity);
        ui.painter().rect_filled(bar, radius, tint);
        let left = bar.left() + bar.width() * (2.0 * sweep - 1.0);
        let mut mesh = egui::Mesh::default();
        for (x, color) in [
            (left, Color32::TRANSPARENT),
            (left + bar.width() / 2.0, tint),
            (left + bar.width(), Color32::TRANSPARENT),
        ] {
            mesh.colored_vertex(egui::pos2(x, bar.top()), color);
            mesh.colored_vertex(egui::pos2(x, bar.bottom()), color);
        }
        for at in [0, 2] {
            mesh.add_triangle(at, at + 1, at + 2);
            mesh.add_triangle(at + 1, at + 2, at + 3);
        }
        ui.painter()
            .with_clip_rect(bar.intersect(ui.clip_rect()))
            .add(mesh);
    }
    // Orca's live region says what the bars are.
    let what = "Loading search results";
    let bars = ui.interact(whole, ui.id().with("skeleton"), Sense::hover());
    bars.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, what));
    say_label(&bars, ui, what);
}

/// A muted line for a pane with nothing to list yet.
pub fn empty_state(ui: &mut Ui, message: &str) {
    nothing(ui, message);
}

fn nothing(ui: &mut Ui, message: &str) -> Response {
    ui.add_space(24.0);
    ui.vertical_centered(|ui| ui.label(egui::RichText::new(message).size(13.0).weak()))
        .inner
}

/// A column of at most `max_width`, centered in the space available.
pub fn column<R>(ui: &mut Ui, max_width: f32, add_contents: impl FnOnce(&mut Ui) -> R) -> R {
    let available = ui.available_width();
    let width = available.min(max_width);
    let spacing = ui.spacing().item_spacing;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(((available - width) / 2.0).floor());
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing = spacing;
            ui.set_width(width);
            add_contents(ui)
        })
        .inner
    })
    .inner
}

#[cfg(test)]
pub(crate) mod dialog_tests;
#[cfg(test)]
mod tests {
    use super::{Glide, handle_band, shortcodes};
    use eframe::egui::{Rect, pos2};

    #[test]
    fn a_name_is_not_ended_by_the_key_that_ends_a_syllable() {
        use eframe::egui::{Event, ImeEvent, Key, TextEdit};
        let mut h = egui_kittest::Harness::builder().build_ui_state(
            |ui, (name, ended): &mut (String, Vec<Key>)| {
                let field = ui.add(super::name_edit("name", TextEdit::singleline(name)));
                if field.lost_focus() {
                    let keys = [Key::Enter, Key::Escape].into_iter();
                    ended.extend(keys.filter(|key| ui.input(|i| i.key_pressed(*key))));
                }
                if !field.has_focus() {
                    field.request_focus();
                }
            },
            (String::new(), vec![]),
        );
        h.run_steps(2);
        let mut send = |events: Vec<Event>| {
            h.input_mut().events.extend(events);
            h.run_steps(2);
            h.state().clone()
        };
        let press = |key| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        };
        let typing = |text: &str| Event::Ime(ImeEvent::Preedit(text.into()));
        send(vec![Event::Ime(ImeEvent::Enabled), typing("하")]);
        send(vec![press(Key::Escape)]);
        send(vec![typing("한")]);
        let end = Event::Ime(ImeEvent::Commit("한".into()));
        assert_eq!(send(vec![end, press(Key::Enter)]), ("한".into(), vec![]));
        assert_eq!(send(vec![press(Key::Enter)]).1, [Key::Enter]);
        assert_eq!(send(vec![press(Key::Escape)]).1, [Key::Enter, Key::Escape]);
    }

    #[test]
    fn a_long_list_of_paths_only_lays_out_what_it_shows() {
        let paths: Vec<_> = (0..10_000).map(|n| format!("file {n}").into()).collect();
        let ctx = super::egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            super::egui::CentralPanel::default().show(ctx, |ui| super::path_list(ui, &paths));
        });
        assert!((1..100).contains(&ctx.fonts(|fonts| fonts.num_galleys_in_cache())));
    }

    #[test]
    fn a_section_folds_with_orcas_timing_and_leaves_the_shared_one_alone() {
        use eframe::egui::{self, Key, accesskit::Role};
        use egui_kittest::kittest::Queryable;
        let mut h = egui_kittest::Harness::builder()
            .with_step_dt(0.01)
            .build_ui_state(
                |ui, shown: &mut (f32, Vec<f32>)| {
                    let header = egui::CollapsingHeader::new("Details");
                    let section = super::section(ui, header, "details", |ui| {
                        ui.label("Body");
                        shown.1.push(ui.ctx().style().animation_time);
                    });
                    shown.1.push(ui.ctx().style().animation_time);
                    shown.0 = section.openness;
                },
                (0.0, vec![]),
            );
        let shared = h.ctx.style().animation_time;
        h.run_steps(2);
        // A header the keys reach and open, as egui's own.
        h.get_by_role_and_label(Role::Button, "Details").focus();
        h.run_steps(1);
        h.key_press(Key::Enter);
        // egui's own time is over well before these frames are.
        h.run_steps(15);
        assert!((0.5..1.0).contains(&h.state().0), "{}", h.state().0);
        h.run_steps(10);
        assert_eq!(h.state().0, 1.0);
        h.get_by_label("Body");
        h.key_press(Key::Enter);
        h.run_steps(14);
        assert!((0.0001..0.5).contains(&h.state().0), "{}", h.state().0);
        h.run_steps(8);
        assert_eq!(h.state().0, 0.0);
        assert!(h.query_by_label("Body").is_none());
        assert!(h.state().1.iter().all(|time| *time == shared));
    }

    #[test]
    fn composition_keys_cannot_open_a_workspace_or_file_and_new_visits_reset_selection() {
        use super::{PaletteRow, palette};
        use eframe::egui::{self, Event, ImeEvent, Key};
        #[derive(Default)]
        struct Test {
            query: String,
            closed: bool,
            picked: Option<usize>,
        }
        for (id, loading) in [("jump-palette", Some(false)), ("quick-open", None)] {
            let mut h = egui_kittest::Harness::builder()
                .with_size(egui::vec2(900., 580.))
                .build_state(
                    move |ctx, s: &mut Test| {
                        if s.closed || s.picked.is_some() {
                            return;
                        }
                        (s.picked, s.closed) = palette(
                            ctx,
                            id,
                            "Search",
                            "No matches",
                            loading,
                            &mut s.query,
                            |ui, field| ui.add(field),
                            |_| {
                                vec![
                                    PaletteRow::new("한글", "first"),
                                    PaletteRow::new("한국", "second"),
                                ]
                            },
                        );
                    },
                    Test::default(),
                );
            h.run_steps(3);
            let field = egui::Id::new(id).with("query");
            let selected = || egui::Id::new(id);
            assert_eq!(h.ctx.memory(|m| m.focused()), Some(field));
            h.input_mut().events.extend([
                Event::Ime(ImeEvent::Enabled),
                Event::Ime(ImeEvent::Preedit("ㅎ".into())),
            ]);
            h.run_steps(2);
            for key in [Key::ArrowDown, Key::ArrowUp, Key::Escape, Key::Tab] {
                h.key_press(key);
                h.run_steps(2);
                assert_eq!(h.ctx.data(|d| d.get_temp::<usize>(selected())), Some(0));
                assert!(!h.state().closed && h.state().picked.is_none());
                assert_eq!(h.ctx.memory(|m| m.focused()), Some(field));
            }
            h.input_mut()
                .events
                .push(Event::Ime(ImeEvent::Commit("한".into())));
            h.key_press(Key::Enter);
            h.run_steps(3);
            assert_eq!(h.state().query, "한");
            assert!(!h.state().closed && h.state().picked.is_none());
            h.key_press(Key::ArrowDown);
            h.run_steps(2);
            h.key_press(Key::Enter);
            h.run_steps(3);
            assert_eq!(h.state().picked, Some(1));
            *h.state_mut() = Test::default();
            h.run_steps(3);
            h.key_press(Key::Enter);
            h.run_steps(2);
            assert_eq!(h.state().picked, Some(0));
        }
    }

    #[test]
    fn the_arrows_mark_rows_and_leave_the_cursor_behind_the_query() {
        use super::{PaletteRow, palette};
        use eframe::egui::{self, Event, Key};
        let frame = |ctx: &egui::Context, query: &mut String| {
            let field = |ui: &mut egui::Ui, field: egui::TextEdit<'_>| ui.add(field);
            palette(ctx, "p", "", "None", None, query, field, |_| {
                vec![PaletteRow::new("one", ""), PaletteRow::new("two", "")]
            });
        };
        let mut h = egui_kittest::Harness::builder().build_state(frame, "ab".to_owned());
        h.run_steps(3);
        let marked = |h: &egui_kittest::Harness<'_, String>| {
            h.ctx.data(|d| d.get_temp::<usize>(egui::Id::new("p")))
        };
        for (key, query) in [(Key::ArrowUp, "abc"), (Key::ArrowDown, "abcc")] {
            h.key_press(key);
            h.run_steps(2);
            assert_eq!(marked(&h), Some(1));
            h.input_mut().events.push(Event::Text("c".into()));
            h.run_steps(2);
            assert_eq!(h.state(), query);
            // Typing marks the first row again.
            assert_eq!(marked(&h), Some(0));
        }
    }

    #[test]
    fn enter_opens_the_row_that_was_marked_when_the_rows_have_changed() {
        use super::{PaletteRow, palette};
        use eframe::egui::{self, Key, vec2};
        use egui_kittest::kittest::Queryable;
        let frame = |ctx: &egui::Context, s: &mut (Vec<&'static str>, Option<&'static str>)| {
            let mut query = String::new();
            let rows = s.0.clone();
            let field = |ui: &mut egui::Ui, field: egui::TextEdit<'_>| ui.add(field);
            let (chosen, _) = palette(ctx, "p", "", "None", None, &mut query, field, |_| {
                rows.iter()
                    .map(|title| PaletteRow::new(*title, ""))
                    .collect()
            });
            if let Some(at) = chosen {
                s.1 = Some(s.0[at]);
            }
        };
        let mut h = egui_kittest::Harness::builder()
            .with_size(vec2(900., 580.))
            .build_state(frame, (vec!["one", "two", "three"], None));
        h.run_steps(3);
        h.key_press(Key::ArrowDown);
        h.run_steps(2);
        // Other rows come before it while the user reaches for Enter.
        h.state_mut().0 = vec!["zero", "half", "one", "two", "three"];
        h.key_press(Key::Enter);
        h.run_steps(2);
        assert_eq!(h.state_mut().1.take(), Some("two"));
        // It is gone: what took its place was not asked for, until it is seen marked.
        h.state_mut().0 = vec!["one", "three"];
        h.key_press(Key::Enter);
        h.run_steps(2);
        assert_eq!(h.state().1, None);
        h.key_press(Key::Enter);
        h.run_steps(2);
        assert_eq!(h.state_mut().1.take(), Some("one"));
        // A click opens what was pressed, also if another row is there when it ends.
        let at = h.get_by_label("three").rect().center();
        for (pressed, rows) in [(true, vec!["one", "three"]), (false, vec!["three", "one"])] {
            h.state_mut().0 = rows;
            h.input_mut().events.push(egui::Event::PointerMoved(at));
            h.input_mut().events.push(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            h.run_steps(1);
        }
        h.run_steps(2);
        assert_eq!(h.state().1, Some("three"));
        // Pushed far down, the marked row comes along into view.
        h.key_press(Key::ArrowDown);
        h.run_steps(2);
        let rows = [vec!["more"; 40], vec!["three", "one"]].concat();
        h.state_mut().0 = rows;
        h.run_steps(8);
        assert!(h.get_by_label("one").rect().bottom() < 540.0);
    }

    #[test]
    fn a_menu_left_open_closes_as_a_palette_opens_and_keeps_no_keys_from_it() {
        use super::{PaletteRow, palette};
        use eframe::egui::{self, Key, LayerId, Popup, pos2, vec2};
        let menu = egui::Id::new("menu");
        let frame = move |ctx: &egui::Context, s: &mut (bool, Option<usize>)| {
            Popup::new(menu, ctx.clone(), pos2(9., 9.), LayerId::background())
                .open_memory(None)
                .show(|ui| ui.label("Menu"));
            if s.0 && s.1.is_none() {
                let field = |ui: &mut egui::Ui, field: egui::TextEdit<'_>| ui.add(field);
                let mut query = String::new();
                (s.1, _) = palette(ctx, "p", "", "None", None, &mut query, field, |_| {
                    vec![PaletteRow::new("one", ""), PaletteRow::new("two", "")]
                });
            }
        };
        let mut h = egui_kittest::Harness::builder()
            .with_size(vec2(900., 580.))
            .build_state(frame, (false, None));
        Popup::open_id(&h.ctx, menu);
        h.run_steps(3);
        assert!(Popup::is_id_open(&h.ctx, menu));
        h.state_mut().0 = true;
        h.run_steps(3);
        assert!(!Popup::is_id_open(&h.ctx, menu));
        for key in [Key::ArrowDown, Key::Enter] {
            h.key_press(key);
            h.run_steps(2);
        }
        assert_eq!(h.state().1, Some(1));
    }

    #[test]
    fn the_search_dialog_s_list_glides_over_150ms_easing_out() {
        let glide = Glide {
            from: 100.0,
            to: 300.0,
            start: 2.0,
            pass: 0,
        };
        assert_eq!(glide.at(2.0), 100.0);
        // Past halfway at half the time, there at 150ms, and staying.
        assert!(glide.at(2.075) > 200.0 && glide.at(2.075) < 300.0);
        assert_eq!((glide.at(2.15), glide.at(9.0)), (300.0, 300.0));
    }

    #[test]
    fn orca_s_band_and_line_lie_across_the_middle_of_the_gutter() {
        // A gutter between cards side by side, and one between cards stacked.
        let gutter = Rect::from_min_max(pos2(600.0, 40.0), pos2(606.0, 700.0));
        let (band, line) = handle_band(gutter, false);
        assert_eq!(
            band,
            Rect::from_min_max(pos2(598.0, 40.0), pos2(608.0, 700.0))
        );
        assert_eq!(
            line,
            Rect::from_min_max(pos2(602.0, 40.0), pos2(604.0, 700.0))
        );
        let gutter = Rect::from_min_max(pos2(300.0, 400.0), pos2(900.0, 406.0));
        let (band, line) = handle_band(gutter, true);
        assert_eq!(
            band,
            Rect::from_min_max(pos2(300.0, 398.0), pos2(900.0, 408.0))
        );
        assert_eq!(
            line,
            Rect::from_min_max(pos2(300.0, 402.0), pos2(900.0, 404.0))
        );
    }

    #[test]
    fn known_shortcodes_become_emoji_and_other_colons_stay() {
        assert_eq!(
            shortcodes("ship :rocket: now").as_deref(),
            Some("ship 🚀 now")
        );
        assert_eq!(shortcodes(":nope: :tada:").as_deref(), Some(":nope: 🎉"));
        assert_eq!(shortcodes("at 10:30:00"), None);
        assert_eq!(shortcodes("half :rocket"), None);
    }
}
