//! Expanding a row is the only action that can request its job logs.

use super::{Branch, Pull, Row, link};
use crate::controls;
use crate::icons::{self, Icon};
use crate::job::Job;
use crate::theme::{self, Palette};
use eframe::egui::{
    self, Color32, Margin, Rect, RichText, Sense, Ui, WidgetInfo, WidgetType, pos2, vec2,
};
use ruca_workspace::github::checks::details::{self, Selection};
use serde_json::Value;
use std::io;

pub(super) enum Details {
    Requested,
    Loading(Job<Value>),
    Ready(Value),
    Failed(io::Error),
    Local,
}

fn appearance(state: &str, p: &Palette) -> (Icon, Color32) {
    match state {
        "success" => (Icon::CircleCheck, p.status_success),
        "failure" | "failed" | "timed_out" | "startup_failure" | "stale" => {
            (Icon::Close, p.destructive)
        }
        "action_required" => (Icon::AlertTriangle, p.status_warning),
        "pending" | "queued" | "in_progress" | "waiting" => (Icon::CircleDot, p.status_warning),
        "skipped" | "cancelled" => (Icon::Minus, p.muted_foreground),
        _ => (Icon::CircleDot, p.muted_foreground),
    }
}

impl Row {
    fn request(&self, ctx: &egui::Context, branch: &Branch, pull: &Pull) -> Details {
        let check_run = (self.kind == "check_run").then_some(self.id);
        let workflow_run = self.workflow;
        // Commit statuses and approval-only suites need not have a run ID.
        // Never look up their unrelated numeric IDs as check runs.
        if check_run.is_none() && workflow_run.is_none() {
            return Details::Local;
        }
        let (root, number, sha) = (branch.root.clone(), pull.number, pull.sha.clone());
        let (name, url, remote) = (self.name.clone(), self.url.clone(), pull.remote);
        Details::Loading(Job::start(ctx, move || {
            details::read_from(
                &root,
                remote,
                Selection {
                    number,
                    commit: Some(&sha),
                    check_run,
                    workflow_run,
                    name: Some(&name),
                    url: url.as_deref(),
                },
            )
        }))
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        branch: &Branch,
        pull: &Pull,
        open: &mut Option<String>,
    ) {
        let p = theme::palette(ui.ctx());
        let expanded = self.details.is_some();
        let clicked = controls::strip(ui, 27.0, 0.0, |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let width = ui.available_width() - if self.url.is_some() { 22.0 } else { 0.0 };
            let (rect, response) = ui.allocate_exact_size(vec2(width, 26.0), Sense::click());
            let label = format!("{}, {}", self.name, self.status.replace('_', " "));
            response.widget_info(|| {
                WidgetInfo::selected(WidgetType::SelectableLabel, true, expanded, &label)
            });
            if ui.is_rect_visible(rect) {
                if expanded || response.hovered() || response.has_focus() {
                    ui.painter()
                        .rect_filled(rect, theme::RADIUS, p.hover(p.sidebar));
                }
                let middle = rect.center().y;
                let glyph = |x| Rect::from_center_size(pos2(x, middle), vec2(13.0, 13.0));
                let (icon, color) = appearance(self.status, &p);
                icons::paint(ui.painter(), glyph(rect.left() + 10.0), icon, color);
                controls::text(
                    ui,
                    pos2(rect.left() + 22.0, middle),
                    width - 42.0,
                    &self.name,
                    theme::sans(12.0),
                    p.foreground,
                );
                let arrow = if expanded {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                };
                icons::paint(
                    ui.painter(),
                    glyph(rect.right() - 9.0),
                    arrow,
                    p.muted_foreground,
                );
            }
            if let Some(url) = &self.url
                && controls::small_icon_button_tip(
                    ui,
                    Icon::ExternalLink,
                    "Open check details",
                    url,
                )
                .clicked()
            {
                *open = Some(url.clone());
            }
            response.on_hover_text(label).clicked()
        });
        if clicked {
            self.details = (!expanded).then_some(Details::Requested);
        }
        if matches!(self.details, Some(Details::Requested)) {
            self.details = Some(self.request(ui.ctx(), branch, pull));
        }
        let Some(detail) = &mut self.details else {
            return;
        };
        if let Details::Loading(job) = detail
            && let Some(result) = job.poll()
        {
            *detail = match result {
                Ok(value) => Details::Ready(value),
                Err(error) => Details::Failed(error),
            };
        }
        controls::card(p.card, p.border)
            .inner_margin(Margin::same(8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 4.0;
                let (_, color) = appearance(self.status, &p);
                ui.label(
                    RichText::new(self.status.replace('_', " "))
                        .size(11.5)
                        .color(color)
                        .strong(),
                );
                for (label, time) in [("Started", &self.started), ("Completed", &self.completed)] {
                    if let Some(time) = time {
                        ui.small(format!("{label} {}", time.replace('T', " ")));
                    }
                }
                match detail {
                    Details::Requested | Details::Loading(_) => {
                        ui.horizontal(|ui| {
                            ui.add(crate::motion::Spinner::new().size(12.0));
                            ui.small("Loading check details…");
                        });
                    }
                    Details::Ready(data) => show_details(ui, data, open),
                    Details::Failed(error) => {
                        ui.label(
                            RichText::new(error.to_string())
                                .size(12.0)
                                .color(p.destructive),
                        );
                        if controls::ghost_button(ui, true, "Retry details").clicked() {
                            *detail = Details::Requested;
                            ui.ctx().request_repaint();
                        }
                    }
                    Details::Local if self.status == "action_required" => {
                        ui.small("Open the pull request on GitHub to review the required action.");
                    }
                    Details::Local => {
                        ui.small("No additional run details available.");
                    }
                }
            });
    }
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value[key].as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn rows<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().map_or(&[], Vec::as_slice)
}

fn status_line(ui: &mut Ui, item: &Value, fallback: &str) {
    let status = text(item, "conclusion")
        .or_else(|| text(item, "status"))
        .unwrap_or("unknown");
    let name = text(item, "name").unwrap_or(fallback);
    let (icon, color) = appearance(status, &theme::palette(ui.ctx()));
    ui.horizontal(|ui| {
        ui.add(icons::widget(icon, 12.0, color));
        ui.add(
            egui::Label::new(
                RichText::new(format!("{name} · {}", status.replace('_', " "))).size(11.5),
            )
            .wrap(),
        );
    });
}

/// Render provider output as plain text. Links and log excerpts come only
/// from the selected check and the backend's verified workflow jobs.
fn show_details(ui: &mut Ui, data: &Value, open: &mut Option<String>) {
    let mut shown = false;
    for key in ["title", "summary", "text"] {
        if let Some(value) = text(data, key) {
            shown = true;
            let value = if value.len() > 8192 {
                format!("{}…", &value[..value.floor_char_boundary(8192)])
            } else {
                value.to_owned()
            };
            let label = RichText::new(value).size(12.0);
            ui.label(if key == "title" {
                label.strong()
            } else {
                label
            });
        }
    }
    if let Some(url) = link(&data["detailsUrl"]).or_else(|| link(&data["url"]))
        && ui.link("View check details").on_hover_text(&url).clicked()
    {
        *open = Some(url);
    }
    let annotations = rows(data, "annotations");
    if !annotations.is_empty() {
        shown = true;
        ui.separator();
        controls::category(ui, "Annotations");
        for entry in annotations {
            let mut location = text(entry, "path").unwrap_or("Annotation").to_owned();
            if let Some(line) = entry["startLine"].as_u64() {
                location.push_str(&format!(":{line}"));
            }
            ui.label(RichText::new(location).monospace().size(11.0).weak());
            for field in ["title", "message"] {
                if let Some(value) = text(entry, field) {
                    ui.label(RichText::new(value).size(12.0));
                }
            }
        }
    }
    let jobs = rows(data, "jobs");
    if !jobs.is_empty() {
        shown = true;
        ui.separator();
        controls::category(ui, "Jobs");
        for job in jobs {
            ui.push_id(job["id"].as_u64(), |ui| {
                status_line(ui, job, "Job");
                if let Some(url) = link(&job["url"])
                    && ui.link("Open job").on_hover_text(&url).clicked()
                {
                    *open = Some(url);
                }
                ui.indent("steps", |ui| {
                    for step in rows(job, "steps") {
                        status_line(ui, step, "Step");
                    }
                });
                match text(job, "logTail") {
                    Some(tail) => {
                        ui.horizontal(|ui| {
                            controls::category(ui, "Log excerpt");
                            if controls::small_icon_button(ui, Icon::Copy, "Copy log excerpt")
                                .clicked()
                            {
                                crate::toast::copy(ui.ctx(), tail.to_owned(), "log excerpt");
                            }
                        });
                        egui::ScrollArea::both()
                            .id_salt("log")
                            .max_height(178.0)
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(RichText::new(tail).monospace().size(11.0))
                                        .extend()
                                        .selectable(true),
                                );
                            });
                    }
                    None if job["logState"] == "error" => {
                        ui.small("Log unavailable");
                    }
                    None if job["logState"] == "empty" => {
                        ui.small("Empty log");
                    }
                    None => {}
                }
            });
        }
        if jobs.len() >= 100 {
            ui.small("Showing first 100 jobs");
        }
    }
    if !shown {
        ui.small("No additional run details available.");
    }
}
