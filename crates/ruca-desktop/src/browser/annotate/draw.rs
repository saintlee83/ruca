//! Orca's Draw: marks over a still picture of the page, copied as one image to paste to an
//! agent. Marks are kept in the picture's own pixels, for the copy to match what was drawn.
use super::{egui, note::SIDE};
use crate::{controls, icons::Icon, image_decode, job::Job, theme};
use egui::{
    Align2, Color32, FontId, Key, Modifiers, Painter, Pos2, Rect, Response, Sense, Shape, Stroke,
    TextureHandle, Ui, Vec2, pos2, vec2,
};
use image::RgbaImage;
use resvg::tiny_skia;
use std::{io, sync::Arc};

const COLORS: [(&str, Color32); 7] = [
    ("Red", Color32::from_rgb(239, 68, 68)),
    ("Orange", Color32::from_rgb(249, 115, 22)),
    ("Yellow", Color32::from_rgb(234, 179, 8)),
    ("Green", Color32::from_rgb(34, 197, 94)),
    ("Blue", Color32::from_rgb(59, 130, 246)),
    ("Black", Color32::from_rgb(17, 24, 39)),
    ("White", Color32::WHITE),
];
const WIDTHS: [f32; 3] = [2.0, 4.0, 8.0];
const FONTS: [f32; 5] = [14.0, 18.0, 24.0, 32.0, 48.0];
/// How near to a mark the eraser takes it.
const REACH: f32 = 8.0;
const HIGHLIGHT: f32 = 0.35;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Tool {
    Pen,
    Highlighter,
    Arrow,
    Rectangle,
    Ellipse,
    Text,
    Eraser,
}

const TOOLS: [(Tool, &str, &str); 7] = [
    (Tool::Pen, "Pencil", "Pen"),
    (Tool::Highlighter, "Highlighter", "Highlighter"),
    (Tool::Arrow, "ArrowUpRight", "Arrow"),
    (Tool::Rectangle, "Square", "Rectangle"),
    (Tool::Ellipse, "Circle", "Ellipse"),
    (Tool::Text, "Type", "Text"),
    (Tool::Eraser, "Eraser", "Eraser"),
];

#[derive(Clone, Debug, PartialEq)]
enum Form {
    Free(Vec<Pos2>),
    Arrow(Pos2, Pos2),
    Rectangle(Rect),
    Ellipse(Rect),
    /// Words in the box they take.
    Text(String, Rect),
}

#[derive(Clone, Debug, PartialEq)]
struct Ink {
    form: Form,
    color: Color32,
    /// The line's width, or the size of the font.
    width: f32,
}

fn outline(rect: Rect) -> Vec<Pos2> {
    vec![
        rect.left_top(),
        rect.right_top(),
        rect.right_bottom(),
        rect.left_bottom(),
        rect.left_top(),
    ]
}

impl Ink {
    /// The lines it is drawn with, and for words the edge of their box.
    fn lines(&self) -> Vec<Vec<Pos2>> {
        match &self.form {
            Form::Free(points) => vec![points.clone()],
            Form::Arrow(from, to) => {
                let back = (*from - *to).normalized() * self.width * 4.0;
                let side = |angle| *to + egui::emath::Rot2::from_angle(angle) * back;
                vec![vec![*from, *to], vec![side(0.45), *to, side(-0.45)]]
            }
            Form::Rectangle(rect) | Form::Text(_, rect) => vec![outline(*rect)],
            Form::Ellipse(rect) => {
                let at = |n| Vec2::angled(n as f32 / 64.0 * std::f32::consts::TAU);
                vec![
                    (0..=64)
                        .map(|n| rect.center() + at(n) * rect.size() / 2.0)
                        .collect(),
                ]
            }
        }
    }

    /// Whether the way from `from` to `to` comes within `reach` of what is drawn.
    fn touched(&self, from: Pos2, to: Pos2, reach: f32) -> bool {
        let reach = match &self.form {
            Form::Text(_, rect) if rect.contains(from) => return true,
            Form::Text(..) => reach,
            _ => reach + self.width / 2.0,
        };
        self.lines().iter().any(|line| match line[..] {
            [dot] => apart(from, to, dot, dot) <= reach,
            _ => line
                .windows(2)
                .any(|w| apart(from, to, w[0], w[1]) <= reach),
        })
    }

    /// The same marks as `render` makes, as the picture shows at `zoom` from `origin`.
    fn paint(&self, painter: &Painter, origin: Pos2, zoom: f32) {
        let place = |p: Pos2| origin + p.to_vec2() * zoom;
        let width = self.width * zoom;
        if let Form::Text(text, rect) = &self.form {
            let put = |by: Vec2, color| {
                let font = FontId::proportional(width);
                painter.text(place(rect.min) + by, Align2::LEFT_TOP, text, font, color);
            };
            for by in halo(width) {
                put(by, behind(self.color));
            }
            put(Vec2::ZERO, self.color);
            return;
        }
        for line in self.lines() {
            let line: Vec<Pos2> = line.into_iter().map(place).collect();
            let (first, last) = (line[0], line[line.len() - 1]);
            let alone = line.len() == 1;
            if !alone {
                painter.add(Shape::line(line, Stroke::new(width, self.color)));
            }
            // A line's round ends, which would show through a highlighter's.
            if alone || self.color.is_opaque() {
                painter.circle_filled(first, width / 2.0, self.color);
                painter.circle_filled(last, width / 2.0, self.color);
            }
        }
    }
}

/// The steps that spread words into an edge which sets them off from the page.
fn halo(font: f32) -> impl Iterator<Item = Vec2> {
    let wide = (font / 12.0).max(1.0);
    (0..8).map(move |n| Vec2::angled(n as f32 * std::f32::consts::FRAC_PI_4) * wide)
}

fn behind(color: Color32) -> Color32 {
    if color == Color32::WHITE {
        Color32::BLACK
    } else {
        Color32::WHITE
    }
}

/// The distance between two straight ways.
fn apart(a: Pos2, b: Pos2, c: Pos2, d: Pos2) -> f32 {
    let turn = |o: Pos2, p: Pos2, q: Pos2| {
        let (p, q) = (p - o, q - o);
        p.x * q.y - p.y * q.x
    };
    if turn(a, b, c) * turn(a, b, d) < 0.0 && turn(c, d, a) * turn(c, d, b) < 0.0 {
        return 0.0;
    }
    let far = |p: Pos2, a: Pos2, b: Pos2| {
        let way = b - a;
        let along = (p - a).dot(way) / way.length_sq().max(f32::MIN_POSITIVE);
        p.distance(a + way * along.clamp(0.0, 1.0))
    };
    far(a, c, d)
        .min(far(b, c, d))
        .min(far(c, a, b))
        .min(far(d, a, b))
}

pub(super) struct Drawing {
    picture: Arc<RgbaImage>,
    texture: TextureHandle,
    inks: Vec<Ink>,
    past: Vec<Vec<Ink>>,
    future: Vec<Vec<Ink>>,
    /// The mark being drawn, with where the pointer was pressed.
    live: Option<(Pos2, Ink)>,
    /// Where the eraser was last, and whether this sweep has taken a mark yet.
    sweep: Option<(Pos2, bool)>,
    tool: Tool,
    color: Color32,
    width: f32,
    font: f32,
    /// Words being typed, and where.
    typing: Option<(Pos2, String)>,
    composing: bool,
    /// The user asked for the copy, which waits for the words being typed.
    copy: bool,
    copying: Option<Job<egui::ColorImage>>,
}

/// What the user did with the drawing.
pub(super) enum End {
    Left,
    Copied(egui::ColorImage),
    Failed(String),
}

impl Drawing {
    /// Reads a picture of the page, bounded as the pictures of notes are.
    pub fn read(ctx: &egui::Context, tiff: &[u8]) -> io::Result<Self> {
        let mut image = image_decode::decode(tiff)?;
        if image.width().max(image.height()) > SIDE {
            image = image.thumbnail(SIDE, SIDE);
        }
        // What is see-through in the page would be in the copy too.
        let picture = image::DynamicImage::ImageRgb8(image.into_rgb8()).into_rgba8();
        let size = [picture.width() as usize, picture.height() as usize];
        let pixels = egui::ColorImage::from_rgba_unmultiplied(size, &picture);
        Ok(Self {
            texture: ctx.load_texture("page drawing", pixels, Default::default()),
            picture: Arc::new(picture),
            inks: Vec::new(),
            past: Vec::new(),
            future: Vec::new(),
            live: None,
            sweep: None,
            tool: Tool::Pen,
            color: COLORS[0].1,
            width: WIDTHS[1],
            font: FONTS[1],
            typing: None,
            composing: false,
            copy: false,
            copying: None,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.inks.is_empty()
    }

    #[cfg(test)]
    pub fn marks(&self) -> usize {
        self.inks.len()
    }

    /// Keeps the marks as they are now, for Undo.
    fn step(&mut self) {
        self.past.push(self.inks.clone());
        self.future.clear();
    }

    /// Whether there is something to undo, and to redo.
    pub fn steps(&self) -> (bool, bool) {
        let ready = self.copying.is_none();
        (
            ready && (self.live.is_some() || !self.past.is_empty()),
            ready && !self.future.is_empty(),
        )
    }

    fn undo(&mut self) {
        if self.live.take().is_none()
            && let Some(inks) = self.past.pop()
        {
            self.future.push(std::mem::replace(&mut self.inks, inks));
        }
        self.sweep = None;
    }

    fn redo(&mut self) {
        if let Some(inks) = self.future.pop() {
            self.past.push(std::mem::replace(&mut self.inks, inks));
        }
        (self.live, self.sweep) = (None, None);
    }

    pub fn show(&mut self, ui: &mut Ui, focused: bool) -> Option<End> {
        if let Some(done) = self.copying.as_ref().and_then(Job::poll) {
            self.copying = None;
            return Some(match done {
                Ok(image) => End::Copied(image),
                Err(e) => End::Failed(e.to_string()),
            });
        }
        let field = ui.id().with("page-drawing-text");
        let owns = ui.memory(|m| m.has_focus(field));
        let composed = controls::ime_navigation(ui, &mut self.composing, owns);
        let free = focused
            && !composed
            && !egui::Popup::is_any_open(ui.ctx())
            && ui.memory(|m| m.top_modal_layer().is_none());
        if free && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            if self.typing.take().is_none() {
                return Some(End::Left);
            }
        } else if free && self.copying.is_none() && ui.memory(|m| m.focused().is_none()) {
            if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z)) {
                self.redo();
            } else if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Z)) {
                self.undo();
            }
        }
        let left = egui::TopBottomPanel::bottom(ui.id().with("draw"))
            .frame(
                egui::Frame::new()
                    .fill(theme::palette(ui.ctx()).card)
                    .inner_margin(egui::Margin::symmetric(12, 6)),
            )
            .show_inside(ui, |ui| self.tools(ui))
            .inner;
        self.board(ui, field);
        if self.copy && self.typing.is_some() {
            ui.memory_mut(|m| m.surrender_focus(field));
            ui.ctx().request_repaint();
        } else if std::mem::take(&mut self.copy) && !self.is_empty() {
            let (ctx, picture, inks) = (ui.ctx().clone(), self.picture.clone(), self.inks.clone());
            self.copying = Some(Job::start(ui.ctx(), move || render(&ctx, &picture, &inks)));
        }
        left.then_some(End::Left)
    }

    /// Whether the user leaves the drawing.
    fn tools(&mut self, ui: &mut Ui) -> bool {
        ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
        let busy = self.copying.is_some();
        ui.horizontal_wrapped(|ui| {
            for (tool, icon, label) in TOOLS {
                let button = controls::small_icon_button(ui, Icon::named(icon), label);
                chosen(ui, &button, self.tool == tool);
                if button.clicked() {
                    self.tool = tool;
                }
            }
            ui.add_space(8.0);
            for (label, color) in COLORS {
                let (rect, swatch) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::click());
                let edge = theme::palette(ui.ctx()).border;
                ui.painter().circle(rect.center(), 7.0, color, (1.0, edge));
                swatch.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label)
                });
                chosen(ui, &swatch, self.color == color);
                if swatch.on_hover_text(label).clicked() {
                    self.color = color;
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            // A button that has no room left goes to the next row whole.
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            let (sizes, size): (&[f32], _) = match self.tool {
                Tool::Text => (&FONTS, &mut self.font),
                _ => (&WIDTHS, &mut self.width),
            };
            for choice in sizes {
                let button = controls::ghost_button(ui, true, &format!("{choice} px"));
                chosen(ui, &button, size == choice);
                if button.clicked() {
                    *size = *choice;
                }
            }
            ui.add_space(8.0);
            let (undo, _) = self.steps();
            let icon = |ui: &mut Ui, on, icon, label| {
                ui.add_enabled_ui(on, |ui| controls::small_icon_button(ui, icon, label))
                    .inner
                    .clicked()
            };
            if icon(ui, undo, Icon::Undo, "Undo") {
                self.undo();
            }
            let (_, redo) = self.steps();
            if icon(ui, redo, Icon::named("Redo2"), "Redo") {
                self.redo();
            }
            if icon(ui, !busy && !self.is_empty(), Icon::Trash2, "Clear all") {
                self.step();
                self.inks.clear();
            }
            ui.add_space(8.0);
            let ready = !busy && (self.typing.is_some() || !self.is_empty());
            if controls::primary_button(ui, ready, "Copy drawing")
                .on_disabled_hover_text("Draw something first.")
                .clicked()
            {
                self.copy = true;
            }
            controls::ghost_button(ui, true, "Discard drawing").clicked()
        })
        .inner
    }

    fn board(&mut self, ui: &mut Ui, field: egui::Id) {
        let (space, response) =
            ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        response
            .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Image, true, "Drawing"));
        let size = vec2(self.picture.width() as f32, self.picture.height() as f32);
        let zoom = (space.size() / size).min_elem();
        if zoom <= 0.0 {
            return;
        }
        let shown = Rect::from_center_size(space.center(), size * zoom);
        if self.copying.is_none() && self.typing.is_none() {
            self.pointer(ui, &response, shown, zoom);
        }
        let painter = ui.painter_at(shown);
        painter.image(
            self.texture.id(),
            shown,
            Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
            Color32::WHITE,
        );
        for ink in self.inks.iter().chain(self.live.iter().map(|(_, ink)| ink)) {
            ink.paint(&painter, shown.min, zoom);
        }
        let Some((at, text)) = &mut self.typing else {
            return;
        };
        let font = FontId::proportional(self.font);
        let from = shown.min + at.to_vec2() * zoom;
        let room = vec2((shown.right() - from.x).max(80.0), self.font * 1.5);
        let input = ui.put(
            Rect::from_min_size(from, room),
            egui::TextEdit::singleline(text)
                .id(field)
                .font(font.clone())
                .text_color(self.color)
                .hint_text("Type here")
                .frame(false)
                .margin(egui::Margin::ZERO)
                .char_limit(200),
        );
        ui.ctx()
            .accesskit_node_builder(field, |node| node.set_label("Text on the drawing"));
        controls::keep_ime_focus(&input, self.composing);
        if input.lost_focus() {
            let text = text.trim().to_owned();
            let at = *at;
            self.typing = None;
            if !text.is_empty() {
                let layout = |f: &egui::text::Fonts| {
                    f.layout_no_wrap(text.clone(), font, self.color).size() / zoom
                };
                let form = Form::Text(text.clone(), Rect::from_min_size(at, ui.fonts(layout)));
                self.step();
                self.inks.push(Ink {
                    form,
                    color: self.color,
                    width: self.font / zoom,
                });
            }
        } else if !input.has_focus() {
            input.request_focus();
        }
    }

    fn pointer(&mut self, ui: &Ui, response: &Response, shown: Rect, zoom: f32) {
        let within = Rect::from_min_size(Pos2::ZERO, shown.size() / zoom);
        let place = |p: Pos2| within.clamp(((p - shown.min) / zoom).to_pos2());
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        }
        if let Some(at) = response.interact_pointer_pos().map(place) {
            let from = ui.input(|i| i.pointer.press_origin()).map_or(at, place);
            let start = response.drag_started();
            match self.tool {
                Tool::Text if response.clicked() => self.typing = Some((at, String::new())),
                Tool::Text => (),
                Tool::Eraser if response.clicked() => {
                    // A click takes the topmost mark only.
                    let hit = |ink: &Ink| ink.touched(at, at, REACH / zoom);
                    if let Some(top) = self.inks.iter().rposition(hit) {
                        self.step();
                        self.inks.remove(top);
                    }
                }
                Tool::Eraser => {
                    if start {
                        self.sweep = Some((from, false));
                    }
                    if let Some((last, taken)) = self.sweep {
                        let hit = |ink: &Ink| ink.touched(last, at, REACH / zoom);
                        let any = self.inks.iter().any(hit);
                        if any {
                            if !taken {
                                self.step();
                            }
                            self.inks.retain(|ink| !hit(ink));
                        }
                        self.sweep = Some((at, taken || any));
                    }
                }
                tool => {
                    let dot = response.clicked() && matches!(tool, Tool::Pen | Tool::Highlighter);
                    if start || dot {
                        self.live = Some((from, self.ink(tool, from, zoom)));
                    }
                    if let Some((from, ink)) = &mut self.live {
                        match &mut ink.form {
                            Form::Free(points) if points.last() != Some(&at) => points.push(at),
                            Form::Arrow(_, to) => *to = at,
                            Form::Rectangle(rect) | Form::Ellipse(rect) => {
                                *rect = Rect::from_two_pos(*from, at);
                            }
                            _ => (),
                        }
                    }
                }
            }
        }
        if !response.dragged() {
            self.sweep = None;
            if let Some((_, ink)) = self.live.take() {
                self.step();
                self.inks.push(ink);
            }
        }
    }

    fn ink(&self, tool: Tool, at: Pos2, zoom: f32) -> Ink {
        let rect = Rect::from_min_max(at, at);
        let width = self.width / zoom;
        let (form, color, width) = match tool {
            Tool::Highlighter => (
                Form::Free(vec![at]),
                self.color.gamma_multiply(HIGHLIGHT),
                width * 4.0,
            ),
            Tool::Arrow => (Form::Arrow(at, at), self.color, width),
            Tool::Rectangle => (Form::Rectangle(rect), self.color, width),
            Tool::Ellipse => (Form::Ellipse(rect), self.color, width),
            _ => (Form::Free(vec![at]), self.color, width),
        };
        Ink { form, color, width }
    }
}

fn chosen(ui: &Ui, button: &Response, on: bool) {
    ui.ctx()
        .accesskit_node_builder(button.id, |node| node.set_selected(on));
    if on {
        let edge = Stroke::new(1.0_f32, theme::palette(ui.ctx()).link);
        let inside = egui::StrokeKind::Inside;
        ui.painter().rect_stroke(button.rect, 4, edge, inside);
    }
}

/// The picture with the marks on it.
fn render(ctx: &egui::Context, picture: &RgbaImage, inks: &[Ink]) -> io::Result<egui::ColorImage> {
    let failed = || io::Error::other("The picture could not be drawn on.");
    let (width, height) = picture.dimensions();
    let size = tiny_skia::IntSize::from_wh(width, height).ok_or_else(failed)?;
    // Opaque, so the same with its alpha multiplied in.
    let mut page =
        tiny_skia::Pixmap::from_vec(picture.as_raw().clone(), size).ok_or_else(failed)?;
    for ink in inks {
        if let Form::Text(text, rect) = &ink.form {
            write(ctx, &mut page, text, rect.min, ink);
            continue;
        }
        let mut paint = tiny_skia::Paint::default();
        let [r, g, b, a] = ink.color.to_srgba_unmultiplied();
        paint.set_color_rgba8(r, g, b, a);
        let line_cap = if ink.color.is_opaque() {
            tiny_skia::LineCap::Round
        } else {
            tiny_skia::LineCap::Butt
        };
        let stroke = tiny_skia::Stroke {
            width: ink.width,
            line_cap,
            line_join: tiny_skia::LineJoin::Round,
            ..Default::default()
        };
        let (mut lines, mut dots) = (tiny_skia::PathBuilder::new(), None);
        for line in ink.lines() {
            if let [dot] = line[..] {
                dots = tiny_skia::PathBuilder::from_circle(dot.x, dot.y, ink.width / 2.0);
                continue;
            }
            lines.move_to(line[0].x, line[0].y);
            for point in &line[1..] {
                lines.line_to(point.x, point.y);
            }
        }
        let still = tiny_skia::Transform::identity();
        if let Some(lines) = lines.finish() {
            page.stroke_path(&lines, &paint, &stroke, still, None);
        }
        if let Some(dots) = dots {
            page.fill_path(&dots, &paint, tiny_skia::FillRule::Winding, still, None);
        }
    }
    Ok(egui::ColorImage::from_rgba_premultiplied(
        [width as usize, height as usize],
        page.data(),
    ))
}

/// Writes words with the window's own fonts, which have what the user can type.
fn write(ctx: &egui::Context, page: &mut tiny_skia::Pixmap, text: &str, at: Pos2, ink: &Ink) {
    let mut dots = Vec::new();
    ctx.fonts(|fonts| {
        let scale = fonts.pixels_per_point();
        let font = FontId::proportional(ink.width / scale);
        let words = fonts.layout_no_wrap(text.to_owned(), font, Color32::WHITE);
        let atlas = fonts.image();
        for row in &words.rows {
            for glyph in &row.glyphs {
                let uv = glyph.uv_rect;
                let from = at + (row.pos + glyph.pos.to_vec2() + uv.offset).to_vec2() * scale;
                for y in uv.min[1]..uv.max[1] {
                    for x in uv.min[0]..uv.max[0] {
                        let ink = atlas[(x.into(), y.into())].a();
                        let by = vec2((x - uv.min[0]).into(), (y - uv.min[1]).into());
                        if ink > 0 {
                            dots.push((from + by, ink));
                        }
                    }
                }
            }
        }
    });
    let (width, height) = (page.width() as f32, page.height() as f32);
    let data = page.data_mut();
    let mut put = |by: Vec2, color: Color32| {
        for (dot, ink) in &dots {
            let dot = (*dot + by).round();
            if dot.x < 0.0 || dot.y < 0.0 || dot.x >= width || dot.y >= height {
                continue;
            }
            let at = (dot.y as usize * width as usize + dot.x as usize) * 4;
            for (under, over) in data[at..at + 3].iter_mut().zip(color.to_array()) {
                let ink = u32::from(*ink);
                *under = ((u32::from(over) * ink + u32::from(*under) * (255 - ink)) / 255) as u8;
            }
        }
    };
    for by in halo(ink.width) {
        put(by, behind(ink.color));
    }
    put(Vec2::ZERO, ink.color);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_eraser_takes_a_mark_by_its_ink_even_between_two_reports_of_the_pointer() {
        let mark = |form| Ink {
            form,
            color: Color32::RED,
            width: 4.0,
        };
        let rect = Rect::from_min_max(pos2(10.0, 10.0), pos2(110.0, 110.0));
        let (inside, out) = (pos2(60.0, 60.0), pos2(300.0, 60.0));
        for form in [Form::Rectangle(rect), Form::Ellipse(rect)] {
            let hollow = mark(form);
            assert!(!hollow.touched(inside, inside, 8.0));
            assert!(hollow.touched(pos2(111.0, 60.0), pos2(111.0, 60.0), 8.0));
            assert!(hollow.touched(inside, out, 8.0));
        }
        assert!(mark(Form::Text("x".into(), rect)).touched(inside, inside, 8.0));
        let dot = mark(Form::Free(vec![inside]));
        assert!(dot.touched(inside, inside, 8.0) && !dot.touched(out, out, 8.0));
        // An arrow's head is ink beside its shaft.
        let arrow = mark(Form::Arrow(pos2(0.0, 0.0), pos2(100.0, 0.0)));
        let beside = pos2(86.0, 6.0);
        assert!(arrow.touched(beside, beside, 0.0));
        let beside = pos2(50.0, 6.0);
        assert!(!arrow.touched(beside, beside, 0.0));
    }
}
