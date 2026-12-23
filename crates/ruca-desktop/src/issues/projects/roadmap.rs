//! The timeline of a saved roadmap view. GitHub's API does not say which fields place its
//! items, so they are chosen by kind and name as Orca does. Dates are calendar days
//! throughout: no time zone takes part.

use super::cells::Place;
use super::data::{Field, Row};
use super::render::{HEIGHT, Look, cell, dot};
use crate::{
    controls,
    icons::{self, Icon},
    theme,
};
use eframe::egui::{
    self, Rect, RichText, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, WidgetInfo, WidgetType,
    pos2, vec2,
};
use jiff::{Span as Length, civil::Date};
use regex::Regex;
use serde_json::Value;
use std::{collections::BTreeSet, ops::Range, sync::LazyLock, time::Duration};

static START: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("(?i)start|kick.?off|begin").expect("valid pattern"));
static TARGET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new("(?i)target|end|due|finish|complet|deadline|ship").expect("valid pattern")
});

fn day(value: &Value) -> Option<Date> {
    // GitHub sends YYYY-MM-DD. The date of a longer timestamp is taken as it is written.
    value.as_str()?.get(..10)?.parse().ok()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Span {
    start: Date,
    /// The last day, which belongs to the span.
    last: Date,
    /// Only one date is known.
    point: bool,
}

impl Span {
    /// The days of an iteration, from an item's cell or from the field's own list.
    pub fn iteration(value: &Value) -> Option<Self> {
        let start = day(&value["startDate"])?;
        let more = value["duration"].as_i64().unwrap_or(1).max(1) - 1;
        let last = Length::new()
            .try_days(more)
            .map_or(Date::MAX, |more| start.saturating_add(more));
        Some(Self {
            start,
            last,
            point: false,
        })
    }

    fn of(row: &Row, fields: &[Field]) -> Option<Self> {
        if let [field] = fields
            && field.kind == "iteration"
        {
            return Self::iteration(row.value(field));
        }
        let dates = fields.iter().filter_map(|f| day(&row.value(f)["date"]));
        let mut dates = dates.collect::<Vec<_>>();
        // Reversed dates keep their bar.
        dates.sort();
        Some(Self {
            start: *dates.first()?,
            last: *dates.last()?,
            point: dates.len() == 1,
        })
    }

    fn label(&self) -> String {
        let text = |date: Date| date.strftime("%b %-d, %Y").to_string();
        if self.point {
            text(self.start)
        } else {
            format!("{} – {}", text(self.start), text(self.last))
        }
    }
}

/// The start and target fields, or the only date or iteration field.
fn pick(fields: &[&Field]) -> Option<Vec<Field>> {
    let dates = fields
        .iter()
        .filter(|f| f.kind == "field" && f.data_type == "DATE");
    let dates = dates.copied().collect::<Vec<_>>();
    let start = dates.iter().position(|f| START.is_match(&f.name));
    let target =
        (0..dates.len()).find(|at| Some(*at) != start && TARGET.is_match(&dates[*at].name));
    // A field without a telling name takes the role that is left.
    let other = |taken: usize| (0..dates.len()).find(|at| *at != taken);
    let pair = match (start, target) {
        (Some(start), Some(target)) => Some((start, target)),
        (Some(start), None) => other(start).map(|target| (start, target)),
        (None, Some(target)) => other(target).map(|start| (start, target)),
        (None, None) => (dates.len() > 1).then_some((0, 1)),
    };
    if let Some((start, target)) = pair {
        return Some(vec![dates[start].clone(), dates[target].clone()]);
    }
    let iteration = fields.iter().find(|f| f.kind == "iteration");
    let only = iteration.or(dates.first())?;
    Some(vec![(*only).clone()])
}

/// Date and iteration fields that only the items mention, for a view that shows none.
fn mentioned(rows: &[Row]) -> Vec<Field> {
    let mut fields: Vec<Field> = Vec::new();
    for (id, value) in rows.iter().flat_map(Row::values) {
        let (kind, data_type, name) = match value["kind"].as_str() {
            Some("date") => ("field", "DATE", "Date"),
            Some("iteration") => ("iteration", "ITERATION", "Iteration"),
            _ => continue,
        };
        if fields.iter().all(|f| f.id != *id) {
            let name = value["fieldName"].as_str().unwrap_or(name);
            fields.push(Field {
                id: id.clone(),
                kind: kind.into(),
                ..Field::synthetic(data_type, name)
            });
        }
    }
    fields
}

pub(super) struct Timeline {
    /// The names of the fields that place the items.
    placed: String,
    /// The days of each row of the table.
    spans: Vec<Option<Span>>,
    /// The single-select field that colors the bars.
    color: Option<Field>,
}

impl Timeline {
    /// `fields` are those the view shows, sorts by and groups by. None without a field to
    /// place items on.
    pub fn new(rows: &[Row], fields: &[&Field], color: Option<&Field>) -> Option<Self> {
        let source = pick(fields).or_else(|| pick(&mentioned(rows).iter().collect::<Vec<_>>()))?;
        let names = source.iter().map(|f| f.name.as_str()).collect::<Vec<_>>();
        Some(Self {
            placed: names.join(" → "),
            spans: rows.iter().map(|row| Span::of(row, &source)).collect(),
            color: color.cloned(),
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Zoom {
    #[default]
    Month,
    Quarter,
    Year,
}

impl Zoom {
    /// The months in one column, the fewest columns, and a column's width.
    fn column(self) -> (i32, i32, f32) {
        match self {
            Self::Month => (1, 6, 148.0),
            Self::Quarter => (3, 4, 128.0),
            Self::Year => (12, 3, 160.0),
        }
    }

    fn index(self, date: Date) -> i32 {
        let months = i32::from(date.year()) * 12 + i32::from(date.month()) - 1;
        months.div_euclid(self.column().0)
    }
}

/// A mistyped year must not make an endless timeline. Bars beyond it stop at its edge.
const MOST: i32 = 480;

/// The columns of the timeline, counted in months, quarters or years since year 0.
struct Scale {
    zoom: Zoom,
    first: i32,
    count: i32,
}

impl Scale {
    /// Covers the spans and today, with one more column on each side.
    fn new(spans: impl Iterator<Item = Span>, zoom: Zoom, today: Date) -> Self {
        let (from, to) = spans.fold((today, today), |(from, to), span| {
            (from.min(span.start), to.max(span.last))
        });
        let mut first = zoom.index(from) - 1;
        let mut end = (zoom.index(to) + 2).max(first + zoom.column().1);
        if end - first > MOST {
            first = first.max(zoom.index(today) + 2 - MOST);
            end = end.min(first + MOST);
        }
        Self {
            zoom,
            first,
            count: end - first,
        }
    }

    /// Where `date` begins, or ends if `after`, in columns from the left edge.
    fn at(&self, date: Date, after: bool) -> f32 {
        let column = self.zoom.index(date) - self.first;
        if column < 0 {
            return 0.0;
        }
        if column >= self.count {
            return self.count as f32;
        }
        let months = self.zoom.column().0 as i8;
        let within = (date.month() - 1) % months;
        let days = |months: Range<i8>| -> i32 {
            months
                .map(|m| jiff::civil::date(date.year(), date.month() - within + m, 1))
                .map(|month| i32::from(month.days_in_month()))
                .sum()
        };
        let passed = days(0..within) + i32::from(date.day()) - i32::from(!after);
        column as f32 + passed as f32 / days(0..months) as f32
    }

    fn label(&self, column: i32) -> String {
        let month = (self.first + column) * self.zoom.column().0;
        let (year, month) = (month.div_euclid(12), month.rem_euclid(12));
        match self.zoom {
            Zoom::Year => year.to_string(),
            Zoom::Quarter => format!("Q{} {year}", month / 3 + 1),
            Zoom::Month => {
                let name = jiff::civil::date(2000, month as i8 + 1, 1).strftime("%b");
                if column == 0 || month == 0 {
                    format!("{name} {year}")
                } else {
                    name.to_string()
                }
            }
        }
    }
}

#[derive(Default)]
pub(super) struct State {
    folded: BTreeSet<String>,
    /// The timeline was scrolled to today once. Reading it again keeps the user's place.
    placed: bool,
}

/// A part of the timeline that is drawn, and can be clicked, only within `clip`.
fn part(ui: &mut Ui, id: impl std::hash::Hash, rect: Rect, clip: Rect) -> Ui {
    let mut part = ui.new_child(UiBuilder::new().id_salt(id).max_rect(rect));
    part.set_clip_rect(clip.intersect(ui.clip_rect()));
    part.spacing_mut().item_spacing = egui::Vec2::ZERO;
    part
}

fn toolbar(ui: &mut Ui, timeline: &Timeline, zoom: Zoom, state: &mut State) -> Zoom {
    let mut next = zoom;
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(12, 4))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.weak(format!("Placed by {}", timeline.placed));
                let undated = timeline.spans.iter().filter(|s| s.is_none()).count();
                if undated > 0 {
                    ui.weak(format!("·  {undated} without dates"));
                }
                if controls::ghost_button(ui, true, "Today").clicked() {
                    state.placed = false;
                }
                let zooms = [
                    (Zoom::Month, "Month"),
                    (Zoom::Quarter, "Quarter"),
                    (Zoom::Year, "Year"),
                ];
                if let Some(picked) = controls::segmented(ui, zoom, &zooms) {
                    state.placed &= picked == zoom;
                    next = picked;
                }
            });
        });
    next
}

/// Draws the bar of one item from `left` to `right`. Reports a click on it.
fn bar(
    ui: &mut Ui,
    lane: Rect,
    (left, right): (f32, f32),
    row: &Row,
    span: Span,
    ink: &str,
) -> bool {
    let p = theme::palette(ui.ctx());
    let title = row.title();
    let font = theme::sans(11.0);
    let mark = if span.point { 14.0 } else { 0.0 };
    let (left, width) = if span.point {
        // One day is too narrow for a title, so the title sets the width.
        let text = controls::truncated(ui, &title, font.clone(), p.foreground, 210.0);
        (left - 6.0, text.size().x + mark + 18.0)
    } else {
        (left, (right - left).max(24.0))
    };
    let left = left.min(lane.width() - width).max(0.0);
    let rect = Rect::from_min_size(
        pos2(lane.left() + left, lane.center().y - 11.0),
        vec2(width, 22.0),
    );
    let response = ui.allocate_rect(rect, Sense::click());
    let dates = span.label();
    let name = format!("{title} — {dates}");
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &name));
    if ui.is_rect_visible(rect) {
        let color = dot(ink, &p);
        let hot = response.hovered() || response.has_focus();
        let edge = if response.has_focus() {
            p.ring
        } else {
            color.gamma_multiply(0.5)
        };
        ui.painter().rect(
            rect,
            6,
            color.gamma_multiply(if hot { 0.36 } else { 0.22 }),
            (1.0, edge),
            StrokeKind::Inside,
        );
        if span.point {
            let center = pos2(rect.left() + 12.0, rect.center().y);
            let corners = [(0.0, -5.0), (5.0, 0.0), (0.0, 5.0), (-5.0, 0.0)];
            let corners = corners.map(|(x, y)| center + vec2(x, y)).to_vec();
            ui.painter()
                .add(Shape::convex_polygon(corners, color, Stroke::NONE));
        }
        // A bar that began before the visible days still shows its title.
        let from = rect.left().max(ui.clip_rect().left()) + mark + 8.0;
        controls::text(
            ui,
            pos2(from, rect.center().y),
            rect.right() - from - 6.0,
            &title,
            font,
            p.foreground,
        );
    }
    response
        .on_hover_text(format!("{title}\n{dates}"))
        .clicked()
}

enum Line {
    Group(usize),
    Item(usize),
}

pub(super) fn show(
    ui: &mut Ui,
    place: Place<'_>,
    timeline: &Timeline,
    state: &mut State,
) -> Option<usize> {
    let table = place.table;
    let p = theme::palette(ui.ctx());
    let today = jiff::Zoned::now().date();
    // The line moves on at midnight.
    ui.ctx().request_repaint_after(Duration::from_secs(60));
    // shortcut: the zoom lasts until Ruca is closed, save it once Tasks can reach the settings.
    let key = egui::Id::new("roadmap-zoom");
    let zoom = ui.data(|data| data.get_temp(key)).unwrap_or_default();
    let zoom = toolbar(ui, timeline, zoom, state);
    ui.data_mut(|data| data.insert_temp(key, zoom));

    let mut lines = Vec::new();
    if table.groups.is_empty() {
        lines.extend((0..table.rows.len()).map(Line::Item));
    }
    for (at, group) in table.groups.iter().enumerate() {
        lines.push(Line::Group(at));
        if !state.folded.contains(&group.id) {
            lines.extend(group.rows.iter().copied().map(Line::Item));
        }
    }
    let scale = Scale::new(timeline.spans.iter().flatten().copied(), zoom, today);
    let column = zoom.column().2;
    let names = 280.0_f32.min(ui.available_width() * 0.5);
    let days = scale.count as f32 * column;
    let now = scale.at(today, false) * column;
    let mut area = egui::ScrollArea::both()
        .id_salt("roadmap")
        .auto_shrink([false, false]);
    if !std::mem::replace(&mut state.placed, true) {
        let lead = (ui.available_width() - names) / 3.0;
        area = area.horizontal_scroll_offset((now - lead).max(0.0));
    }
    let mut chosen = None;
    area.show_viewport(ui, |ui, view| {
        let origin = ui.max_rect().min;
        ui.set_min_size(vec2(names + days, HEIGHT * (lines.len() + 1) as f32));
        // The names stay at the left and the dates at the top while the rest scrolls.
        let pane = Rect::from_min_size(origin + view.min.to_vec2(), view.size());
        let left = pane.left() + names;
        let top = pane.top() + HEIGHT;
        let below = pane.with_min_y(top);
        let body = below.with_min_x(left);
        let start = origin.x + names;
        let columns =
            (view.left() / column) as i32..((view.right() - names) / column).ceil().max(0.0) as i32;
        let columns = columns.start..columns.end.min(scale.count);
        let painter = ui.painter().with_clip_rect(body.intersect(ui.clip_rect()));
        for at in columns.clone() {
            painter.vline(start + at as f32 * column, body.y_range(), p.hairline());
        }
        let mark = Stroke::new(1.0, p.foreground.gamma_multiply(0.4));
        painter.vline(start + now, body.y_range(), mark);

        let shown = (view.top() / HEIGHT) as usize..(view.bottom() / HEIGHT).ceil() as usize;
        for (at, line) in lines.iter().enumerate().take(shown.end).skip(shown.start) {
            let y = origin.y + HEIGHT * (at + 1) as f32;
            let band = Rect::from_x_y_ranges(pane.x_range(), y..=y + HEIGHT);
            controls::hairline_below(&part(ui, ("line", at), band, below), band);
            let index = match *line {
                Line::Group(index) => {
                    let group = &table.groups[index];
                    let mut text = format!("{}  ·  {}", group.label, group.rows.len());
                    if let Some(span) = &group.span {
                        text += &format!("  ·  {}", span.label());
                        if (span.start..=span.last).contains(&today) {
                            text += "  ·  Current";
                        }
                    }
                    let mut ui = part(ui, ("group", &group.id), band, below);
                    ui.painter()
                        .rect_filled(band.with_max_y(y + HEIGHT - 1.0), 0, p.card);
                    let fill = controls::RowFill {
                        hover: p.hover(p.card),
                        current: p.accent,
                    };
                    let (rect, row) = controls::row(&mut ui, HEIGHT, false, true, fill, &text);
                    let folded = state.folded.contains(&group.id);
                    icons::paint(
                        ui.painter(),
                        Rect::from_center_size(
                            pos2(rect.left() + 14.0, rect.center().y),
                            vec2(12.0, 12.0),
                        ),
                        if folded {
                            Icon::ChevronRight
                        } else {
                            Icon::ChevronDown
                        },
                        p.muted_foreground,
                    );
                    controls::text(
                        &ui,
                        pos2(rect.left() + 26.0, rect.center().y),
                        rect.width() - 34.0,
                        &text,
                        theme::sans(11.0),
                        p.muted_foreground,
                    );
                    if row.clicked() && !state.folded.remove(&group.id) {
                        state.folded.insert(group.id.clone());
                    }
                    continue;
                }
                Line::Item(index) => index,
            };
            let row = &table.rows[index];
            let name = band.with_max_x(left);
            let mut ui_name = part(ui, ("name", &row.id), name, name.intersect(below));
            let look = if row.restricted() {
                Look::Value
            } else {
                Look::Title
            };
            let title = row.title();
            let span = timeline.spans[index];
            let room = if span.is_some() { 0.0 } else { 58.0 };
            if cell(&mut ui_name, names - room, &title, &title, look).clicked() {
                chosen = Some(index);
            }
            let Some(span) = span else {
                let label = RichText::new("No dates").small().weak();
                ui_name.put(name.with_min_x(left - room), egui::Label::new(label));
                continue;
            };
            let lane = Rect::from_x_y_ranges(start..=start + days, band.y_range());
            let ends = (
                scale.at(span.start, false) * column,
                scale.at(span.last, true) * column,
            );
            let color = timeline.color.as_ref().map(|field| row.value(field));
            let color = color.and_then(|value| value["color"].as_str());
            let mut ui = part(ui, ("bar", &row.id), lane, body);
            if bar(&mut ui, lane, ends, row, span, color.unwrap_or_default()) {
                chosen = Some(index);
            }
        }

        let head = pane.with_max_y(top);
        for at in columns {
            let rect = Rect::from_min_size(
                pos2(start + at as f32 * column, head.top()),
                vec2(column, HEIGHT),
            );
            let mut ui = part(ui, ("column", at), rect, head.with_min_x(left));
            let label = scale.label(at);
            cell(&mut ui, column, &label, &label, Look::Heading);
        }
        let corner = head.with_max_x(left);
        let mut corner = part(ui, "corner", corner, corner);
        cell(&mut corner, names, "Item", "Item", Look::Heading);
        let painter = ui.painter().with_clip_rect(pane.intersect(ui.clip_rect()));
        painter.vline(left, pane.y_range(), p.hairline());
        painter
            .with_clip_rect(head.with_min_x(left).intersect(ui.clip_rect()))
            .vline(start + now, head.y_range(), mark);
    });
    chosen
}

#[cfg(test)]
mod tests;
