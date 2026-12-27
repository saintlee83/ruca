//! Local run history. Schedule IDs distinguish identically named rules and
//! run IDs distinguish two runs launched during the same millisecond.
use super::{Ask, BotTarget, Row, Run, Uuid, controls, place, theme};
use eframe::egui::{self, Align2, RichText, Ui, pos2, vec2};
use ruca_sessions::Store;
use std::cmp::Reverse;
use unicode_normalization::UnicodeNormalization;

mod detail;
#[cfg(test)]
mod tests;

/// The style of what a run printed and was asked.
pub(super) fn output() -> egui::TextStyle {
    egui::TextStyle::Name("automation-output".into())
}

const DAY: u64 = 86_400_000;
pub(super) const PER_SCHEDULE: u16 = 50;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Refresh {
    None,
    History,
    Manual,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Key {
    schedule: Uuid,
    run: Uuid,
}

impl Key {
    pub(super) fn of(row: &Row, run: &Run) -> Self {
        Self {
            schedule: row.schedule.id,
            run: run.id,
        }
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Hash)]
enum Status {
    #[default]
    All,
    Running,
    Waiting,
    Succeeded,
    Failed,
    Interrupted,
    PrecheckSkipped,
    Skipped,
    Other,
}

impl Status {
    fn of(run: &Run) -> Self {
        match run.state.as_str() {
            "queued" | "starting" | "running" => Self::Running,
            "waiting" => Self::Waiting,
            "completed" => Self::Succeeded,
            "failed" | "error" => Self::Failed,
            "canceled" | "cancelled" | "interrupted" | "stopped" => Self::Interrupted,
            "skipped_precheck" => Self::PrecheckSkipped,
            "skipped_missed" => Self::Skipped,
            _ if run.error.is_some() => Self::Failed,
            _ => Self::Other,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::All => "All statuses",
            Self::Running => "Running",
            Self::Waiting => "Needs input",
            Self::Succeeded => "Succeeded",
            Self::Failed => "Failed",
            Self::Interrupted => "Interrupted",
            Self::PrecheckSkipped => "Precheck skipped",
            Self::Skipped => "Skipped",
            Self::Other => "Other",
        }
    }

    fn ink(self, p: &theme::Palette) -> egui::Color32 {
        match self {
            Self::Running | Self::Waiting => p.status_warning,
            Self::Succeeded => p.status_success,
            Self::Failed => p.destructive,
            _ => p.muted_foreground,
        }
    }

    /// No agent started, on purpose.
    fn skipped(self) -> bool {
        matches!(self, Self::PrecheckSkipped | Self::Skipped)
    }
}

/// Whether the run still holds back the next one. A question in a chat does not.
pub(super) fn works(run: &Run) -> bool {
    let status = Status::of(run);
    status == Status::Running || status == Status::Waiting && run.in_terminal
}

/// When a run started and, for a late one, for which time.
pub(super) fn started(run: &Run) -> String {
    let at = stamp(run.created_ms);
    if run.created_ms.saturating_sub(run.slot_ms) > crate::chat::automation_runs::LATE_MS {
        format!("{at}\nDue {}", stamp(run.slot_ms))
    } else {
        at
    }
}

pub(super) fn stamp(ms: u64) -> String {
    i64::try_from(ms)
        .ok()
        .and_then(|value| jiff::Timestamp::from_millisecond(value).ok())
        .map_or_else(
            || "Time unavailable".into(),
            |at| {
                at.to_zoned(jiff::tz::TimeZone::system())
                    .strftime("%Y-%m-%d %H:%M:%S %:z")
                    .to_string()
            },
        )
}

fn searchable(text: &str) -> String {
    text.nfc().collect::<String>().to_lowercase()
}

fn destination(run: &Run, bots: &[BotTarget]) -> String {
    let workspace = place(&run.workspace);
    match bots.iter().find(|bot| bot.id == run.bot) {
        Some(bot) if !bot.is_workspace_helper() => format!("{} · {workspace}", bot.name),
        _ => workspace,
    }
}

fn within(at: u64, now: u64, days: u8) -> bool {
    days == 0
        || now
            .checked_sub(at)
            .is_some_and(|age| age <= u64::from(days) * DAY)
}

fn counts<'a>(rows: impl IntoIterator<Item = &'a Run>, now: u64) -> [usize; 4] {
    let mut totals = [0; 4];
    for run in rows {
        let index = match Status::of(run) {
            Status::Succeeded => 0,
            Status::Failed => 1,
            _ => continue,
        };
        if within(run.slot_ms, now, 7) {
            totals[2 + index] += 1;
            if within(run.slot_ms, now, 1) {
                totals[index] += 1;
            }
        }
    }
    totals
}

#[derive(Default)]
pub(super) struct Dashboard {
    scope: Option<Uuid>,
    query: String,
    status: Status,
    days: u8,
    detail: Option<detail::Detail>,
}

impl Dashboard {
    pub(super) fn leave(&mut self) {
        self.detail = None;
    }

    pub(super) fn history(&mut self, schedule: Uuid) {
        *self = Self {
            scope: Some(schedule),
            ..Default::default()
        };
    }

    pub(super) fn inspect(&mut self, key: Key) {
        self.detail = Some(detail::Detail::new(key, true));
    }

    fn filters(&mut self, ui: &mut Ui, rows: &[Row]) {
        let max = ui.available_width();
        ui.horizontal_wrapped(|ui| {
            let chosen = self.scope.map_or_else(
                || "All automations".to_owned(),
                |id| {
                    rows.iter().find(|row| row.schedule.id == id).map_or_else(
                        || "Missing automation".into(),
                        |row| format!("{} · {}", row.schedule.name, place(&row.workspace)),
                    )
                },
            );
            egui::ComboBox::from_id_salt("run-automation")
                .width(max.min(202.))
                .truncate()
                .selected_text(&chosen)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.scope, None, "All automations");
                    for row in rows {
                        let id = row.schedule.id;
                        let label = format!(
                            "{} · {} · {}",
                            row.schedule.name,
                            place(&row.workspace),
                            &id.simple().to_string()[..8]
                        );
                        ui.push_id(id, |ui| {
                            ui.selectable_value(&mut self.scope, Some(id), label)
                                .on_hover_text(format!("{}\n{id}", row.workspace.display()))
                        });
                    }
                })
                .response
                .widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::ComboBox,
                        true,
                        format!("Filter by automation · {chosen}"),
                    )
                });
            egui::ComboBox::from_id_salt("run-status")
                .width(124.)
                .selected_text(self.status.label())
                .show_ui(ui, |ui| {
                    for status in [
                        Status::All,
                        Status::Running,
                        Status::Waiting,
                        Status::Succeeded,
                        Status::Failed,
                        Status::Interrupted,
                        Status::PrecheckSkipped,
                        Status::Skipped,
                    ] {
                        ui.selectable_value(&mut self.status, status, status.label());
                    }
                })
                .response
                .widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::ComboBox,
                        true,
                        format!("Run status · {}", self.status.label()),
                    )
                });
            let field = ui
                .add(
                    egui::TextEdit::singleline(&mut self.query)
                        .hint_text("Search runs")
                        .desired_width(max.min(170.)),
                )
                .on_hover_text("Search by automation, bot, workspace or chat ID.");
            crate::find::page_field(&field, &self.query);
            if (self.scope.is_some()
                || self.status != Status::All
                || self.days != 0
                || !self.query.is_empty())
                && ui.button("Clear filters").clicked()
            {
                *self = Self::default();
            }
        });
    }

    fn summary(&mut self, ui: &mut Ui, totals: [usize; 4]) {
        let p = theme::palette(ui.ctx());
        let columns = if ui.available_width() >= 525. { 4 } else { 2 };
        let width = (ui.available_width() - 6. * (columns as f32 - 1.)) / columns as f32;
        let choices = [
            (Status::Succeeded, 1, "24h"),
            (Status::Failed, 1, "24h"),
            (Status::Succeeded, 7, "7d"),
            (Status::Failed, 7, "7d"),
        ];
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing = vec2(6., 6.);
            for at in (0..4).step_by(columns) {
                ui.horizontal(|ui| {
                    for index in at..at + columns {
                        let (status, days, period) = choices[index];
                        let label = format!("{} · {period}", status.label());
                        let count = totals[index];
                        let active = (self.status, self.days) == (status, days);
                        let (rect, response) =
                            ui.allocate_exact_size(vec2(width, 52.), egui::Sense::click());
                        response.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::WidgetType::Button,
                                true,
                                active,
                                format!("{label} · {count}"),
                            )
                        });
                        let ink = status.ink(&p);
                        let fill = if active {
                            p.accent
                        } else if response.hovered() {
                            p.hover(p.card)
                        } else {
                            p.card
                        };
                        ui.painter().rect(
                            rect,
                            7,
                            fill,
                            (1., if active { ink } else { p.border }),
                            egui::StrokeKind::Inside,
                        );
                        controls::text(
                            ui,
                            pos2(rect.left() + 10., rect.top() + 14.),
                            rect.width() - 18.,
                            &label,
                            theme::sans(11.5),
                            p.muted_foreground,
                        );
                        ui.painter().text(
                            pos2(rect.left() + 10., rect.top() + 34.),
                            Align2::LEFT_CENTER,
                            count.to_string(),
                            theme::sans(18.),
                            ink,
                        );
                        if response
                            .on_hover_text(
                                "Filter by this outcome and scheduled time. Click again to clear.",
                            )
                            .clicked()
                        {
                            (self.status, self.days) = if active {
                                (Status::All, 0)
                            } else {
                                (status, days)
                            };
                        }
                    }
                });
            }
        });
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        rows: &[Row],
        bots: &[BotTarget],
        sessions: &Store,
        now: u64,
        refresh: Refresh,
    ) -> Option<Ask> {
        if let Some(detail) = &mut self.detail {
            let (back, asked) = detail.show(ui, rows, bots, sessions, refresh);
            if back {
                self.detail = None;
            }
            return asked;
        }
        self.filters(ui, rows);
        ui.add_space(10.);
        let mut all = rows
            .iter()
            .filter(|row| self.scope.is_none_or(|id| row.schedule.id == id))
            .flat_map(|row| row.runs.iter().map(move |run| (row, run)))
            .collect::<Vec<_>>();
        let total = all.len();
        self.summary(ui, counts(all.iter().map(|(_, run)| *run), now));
        ui.add_space(8.);
        let query = searchable(self.query.trim());
        all.retain(|(row, run)| {
            (self.status == Status::All || Status::of(run) == self.status)
                && within(run.slot_ms, now, self.days)
                && (query.is_empty()
                    || [
                        row.schedule.name.as_str(),
                        &run.workspace.to_string_lossy(),
                        &destination(run, bots),
                        &run.chat.to_string(),
                    ]
                    .iter()
                    .any(|s| searchable(s).contains(&query)))
        });
        all.sort_by_key(|(row, run)| {
            Reverse((run.created_ms, run.slot_ms, row.schedule.id, run.id))
        });
        let period = match self.days {
            1 => " · Last 24 hours",
            7 => " · Last 7 days",
            _ => "",
        };
        ui.label(
            RichText::new(format!(
                "{} of {total} recent runs{period} · Up to {PER_SCHEDULE} per automation",
                all.len()
            ))
            .size(12.)
            .weak(),
        );
        ui.add_space(6.);
        if all.is_empty() {
            controls::empty_state(
                ui,
                if rows.iter().all(|row| row.runs.is_empty()) {
                    "No runs yet."
                } else {
                    "No matching runs."
                },
            );
            return None;
        }
        let height = if ui.available_width() < 640. {
            52.
        } else {
            let (band, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), 26.), egui::Sense::hover());
            let content = band.shrink2(vec2(9., 0.));
            let [title, status, workspace, time] = columns(content);
            for (x, name) in [
                (title, "Automation"),
                (status, "Status"),
                (workspace, "Workspace"),
                (time, "Started"),
            ] {
                controls::text(
                    ui,
                    pos2(x, band.center().y),
                    90.,
                    name,
                    theme::sans(11.5),
                    theme::palette(ui.ctx()).muted_foreground,
                );
            }
            controls::hairline_below(ui, band);
            38.
        };
        let mut selected = None;
        egui::ScrollArea::vertical()
            .id_salt(("run-list", self.scope, self.status, self.days, &query))
            .auto_shrink([false, false])
            .show_rows(ui, height, all.len(), |ui, range| {
                for (row, run) in &all[range] {
                    let key = Key::of(row, run);
                    if entry(ui, row, run, bots, now, height) {
                        selected = Some(key);
                    }
                }
            });
        if let Some(key) = selected {
            self.detail = Some(detail::Detail::new(key, false));
        }
        None
    }
}

fn columns(rect: egui::Rect) -> [f32; 4] {
    let status = rect.left() + rect.width() * 0.31;
    [rect.left(), status, status + 118., rect.right() - 174.]
}

fn entry(ui: &mut Ui, row: &Row, run: &Run, bots: &[BotTarget], now: u64, height: f32) -> bool {
    let p = theme::palette(ui.ctx());
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), height));
    let response = ui.interact(rect, ui.id().with(Key::of(row, run)), egui::Sense::click());
    let status = Status::of(run);
    let title = &row.schedule.name;
    let owner = destination(run, bots);
    let started = stamp(run.created_ms);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            true,
            format!("View run · {title} · {}", run.chat),
        )
    });
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_description(format!("{} · {owner} · {started}", status.label()))
    });
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(rect, 5, p.hover(p.card));
    }
    let content = rect.shrink2(vec2(9., 0.));
    let compact = height > 40.;
    let y = if compact {
        content.top() + 15.
    } else {
        content.center().y
    };
    let time = if compact {
        crate::chat::ago(run.created_ms, now)
    } else {
        started.clone()
    };
    let [left, status_x, owner_x, time_x] = if compact {
        [
            content.left(),
            content.right() - 106.,
            content.left(),
            content.right() - 50.,
        ]
    } else {
        columns(content)
    };
    let second_y = if compact { y + 21. } else { y };
    let time_width = content.right() - time_x;
    controls::text(
        ui,
        pos2(left, y),
        status_x - left - 12.,
        title,
        theme::sans(13.5),
        p.foreground,
    );
    ui.painter()
        .circle_filled(pos2(status_x, y), 3.5, status.ink(&p));
    controls::text(
        ui,
        pos2(status_x + 10., y),
        96.,
        status.label(),
        theme::sans(12.),
        status.ink(&p),
    );
    controls::text(
        ui,
        pos2(owner_x, second_y),
        time_x - owner_x - 6.,
        &owner,
        theme::sans(12.),
        p.muted_foreground,
    );
    controls::text(
        ui,
        pos2(time_x, second_y),
        time_width,
        &time,
        theme::sans(11.5),
        p.muted_foreground,
    );
    controls::hairline_below(ui, rect);
    response
        .on_hover_text(format!(
            "{title}\n{}\n{}\n{}",
            run.workspace.display(),
            self::started(run),
            run.chat
        ))
        .clicked()
}

pub(super) fn latest(ui: &mut Ui, row: &Row, now: u64) -> Option<Ask> {
    let Some(run) = row.runs.first() else {
        ui.label(RichText::new("Never ran").size(12.5).weak());
        return None;
    };
    let status = Status::of(run);
    let label = format!(
        "{} · {}",
        status.label(),
        crate::chat::ago(run.created_ms, now)
    );
    let click = ui
        .link(RichText::new(label).color(status.ink(&theme::palette(ui.ctx()))))
        .on_hover_text(format!("{}\n{}", started(run), run.workspace.display()));
    click.clicked().then(|| Ask::Inspect(Key::of(row, run)))
}

pub(super) fn rail(ui: &mut Ui, row: &Row, now: u64) -> Option<Ask> {
    ui.label(RichText::new("Recent runs").size(12.).strong());
    if row.runs.is_empty() {
        ui.weak("No runs yet.");
        return None;
    }
    for run in row.runs.iter().take(10) {
        let state = Status::of(run);
        let label = format!(
            "{} · {}",
            state.label(),
            crate::chat::ago(run.created_ms, now)
        );
        let link = ui
            .push_id(run.id, |ui| {
                ui.link(label).on_hover_text(format!(
                    "{}\n{}",
                    started(run),
                    run.workspace.display()
                ))
            })
            .inner;
        if link.clicked() {
            return Some(Ask::Inspect(Key::of(row, run)));
        }
    }
    if ui.button("View runs").clicked() {
        return Some(Ask::History(row.schedule.id));
    }
    None
}
