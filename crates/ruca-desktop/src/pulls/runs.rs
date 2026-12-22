//! Only an explicit run selection can request check output or job logs.
use super::summarize;
use crate::{controls, icons::Icon, job::Job, theme};
use eframe::egui::{self, RichText, Ui};
use ruca_workspace::github::{
    checks::{Check, Report, details::RunSelection},
    pull_details::Revision,
};
use serde_json::Value;
use std::{io, path::Path};

enum Load<T> {
    Pending(Job<T>),
    Ready(io::Result<T>),
}
impl<T: Send + 'static> Load<T> {
    fn get(&mut self) -> Option<&io::Result<T>> {
        if let Self::Pending(job) = self {
            *self = Self::Ready(job.poll()?);
        }
        match self {
            Self::Ready(result) => Some(result),
            Self::Pending(_) => None,
        }
    }
}

#[derive(Default)]
pub(super) struct Runs {
    report: Option<Load<Report>>,
    details: Option<(usize, Load<Value>)>,
}

fn link(raw: Option<&str>) -> Option<String> {
    let url = url::Url::parse(raw?).ok()?;
    (matches!(url.scheme(), "https" | "http")
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none())
    .then(|| url.to_string())
}

fn run_ids(kind: &str, id: u64, workflow: Option<u64>) -> Option<(Option<u64>, Option<u64>)> {
    let check = (kind == "check_run").then_some(id);
    (check.is_some() || workflow.is_some()).then_some((check, workflow))
}

fn fetch(ctx: &egui::Context, path: &Path, rev: &Revision, row: &Check) -> Option<Load<Value>> {
    let (check_run, workflow_run) = run_ids(row.kind, row.id, row.workflow_run_id)?;
    let (rev, path, name, url) = (
        rev.clone(),
        path.to_owned(),
        row.name.clone(),
        link(row.url.as_deref()),
    );
    Some(Load::Pending(Job::start(ctx, move || {
        rev.check_details(
            &path,
            RunSelection {
                check_run,
                workflow_run,
                name: Some(&name),
                url: url.as_deref(),
            },
        )
    })))
}

impl Runs {
    pub(super) fn collect(&mut self) {
        if let Some(load) = &mut self.report {
            let _ = load.get();
        }
        if let Some((_, load)) = &mut self.details {
            let _ = load.get();
        }
    }

    pub(super) fn settled(&self) -> bool {
        matches!(self.report, None | Some(Load::Ready(Ok(_))))
            && matches!(self.details, None | Some((_, Load::Ready(Ok(_)))))
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        header: &ruca_workspace::github::pull_details::Header,
        links: Option<&mut crate::issues::workspaces::Links>,
    ) -> Option<String> {
        let rev = &header.revision;
        let report = self.report.get_or_insert_with(|| {
            let (path, rev) = (path.to_owned(), rev.clone());
            Load::Pending(Job::start(ui.ctx(), move || rev.checks(&path)))
        });
        let Some(result) = report.get() else {
            controls::empty_state(ui, "Loading checks for this revision…");
            return None;
        };
        let report = match result {
            Ok(report) => report,
            Err(error) => {
                if crate::issues::read_error(ui, error) {
                    self.report = None;
                    ui.ctx().request_repaint();
                }
                return None;
            }
        };
        let mut url = None;
        egui::ScrollArea::vertical()
            .id_salt("pr-checks")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::new().inner_margin(12).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(summarize(&report.summary));
                        ui.weak(format!("Head {}", &rev.head[..8]));
                        if let Some(links) = links
                            && report.head_sha == rev.head && report.number == rev.number
                            && report.checks.iter().any(|c| matches!(c.conclusion, Some("failure" | "timed_out")))
                            && ui.button("Fix checks with AI").on_hover_text("Review a prompt with failing check names and outcomes. Logs are excluded.").clicked()
                        {
                            let prompt = super::actions::failure_prompt(report.checks.iter()
                                .map(|check| (check.name.as_str(), check.conclusion.unwrap_or(check.status))));
                            links.help = Some(super::actions::Request::checks(header, prompt));
                        }
                    });
                    for (index, check) in report.checks.iter().enumerate() {
                        ui.separator();
                        if let Some(link) = ui
                            .push_id((check.kind, check.id), |ui| {
                                row(ui, path, rev, check, index, &mut self.details)
                            })
                            .inner
                        {
                            url = Some(link);
                        }
                    }
                });
            });
        url
    }

    #[cfg(test)]
    pub(super) fn fixture(rev: &Revision) -> Self {
        Self {
            report: Some(Load::Ready(Ok(Report {
                number: rev.number,
                head_sha: rev.head.clone(),
                summary: Default::default(),
                checks: vec![],
            }))),
            details: None,
        }
    }
}

fn row(
    ui: &mut Ui,
    path: &Path,
    rev: &Revision,
    check: &Check,
    index: usize,
    details: &mut Option<(usize, Load<Value>)>,
) -> Option<String> {
    let p = theme::palette(ui.ctx());
    let status = check.conclusion.unwrap_or(check.status);
    let color = match status {
        "success" => p.status_success,
        "failure" | "timed_out" | "startup_failure" => p.destructive,
        "queued" | "in_progress" | "waiting" | "pending" | "action_required" => p.status_warning,
        _ => p.muted_foreground,
    };
    let active = details.as_ref().is_some_and(|(at, _)| *at == index);
    let load = |ui: &Ui| fetch(ui.ctx(), path, rev, check).map(|job| (index, job));
    let mut url = None;
    ui.horizontal_wrapped(|ui| {
        ui.colored_label(color, status.replace('_', " "));
        ui.strong(&check.name);
        if run_ids(check.kind, check.id, check.workflow_run_id).is_some() {
            let label = if active {
                "Hide details"
            } else {
                "Inspect run"
            };
            let button = controls::ghost_button(ui, true, label)
                .on_hover_text("Show steps, annotations and available log excerpts");
            if button.clicked() {
                *details = if active { None } else { load(ui) };
            }
        }
        if let Some(link) = link(check.url.as_deref())
            && controls::icon_button(ui, Icon::ExternalLink, "Open check").clicked()
        {
            url = Some(link);
        }
    });
    if let Some(time) = check
        .completed_at
        .as_deref()
        .or(check.started_at.as_deref())
    {
        let prefix = if check.completed_at.is_some() {
            "Completed"
        } else {
            "Started"
        };
        ui.small(format!("{prefix} {}", time.replace('T', " ")));
    }
    if let Some((at, data)) = details
        && *at == index
    {
        match data.get() {
            None => {
                ui.spinner();
            }
            Some(Err(error)) => {
                if crate::issues::read_error(ui, error) {
                    *details = load(ui);
                }
            }
            Some(Ok(data)) => render(ui, data),
        }
    }
    url
}

fn render(ui: &mut Ui, data: &Value) {
    let p = theme::palette(ui.ctx());
    controls::card(p.card, p.border)
        .inner_margin(10)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let mut empty = true;
            for key in ["title", "summary", "text"] {
                if let Some(text) = data[key].as_str().filter(|s| !s.trim().is_empty()) {
                    empty = false;
                    ui.label(text);
                }
            }
            for note in data["annotations"].as_array().into_iter().flatten() {
                empty = false;
                let mut location = note["path"].as_str().unwrap_or("Annotation").to_owned();
                if let Some(line) = note["startLine"].as_u64() {
                    location.push_str(&format!(":{line}"));
                }
                ui.monospace(location);
                for key in ["title", "message"] {
                    if let Some(text) = note[key].as_str() {
                        ui.label(text);
                    }
                }
            }
            for job in data["jobs"].as_array().into_iter().flatten() {
                empty = false;
                ui.separator();
                ui.strong(status_line(job));
                for step in job["steps"].as_array().into_iter().flatten() {
                    ui.small(status_line(step));
                }
                if let Some(log) = job["logTail"].as_str() {
                    ui.collapsing(format!("Log excerpt · job {}", job["id"]), |ui| {
                        egui::ScrollArea::both().max_height(220.0).show(ui, |ui| {
                            ui.add(
                                egui::Label::new(RichText::new(log).monospace().size(12.0))
                                    .extend()
                                    .selectable(true),
                            );
                        });
                    });
                }
            }
            if empty {
                ui.weak("No additional details reported.");
            }
        });
}
fn status_line(value: &Value) -> String {
    let name = value["name"].as_str().unwrap_or("Run");
    let status = value["conclusion"]
        .as_str()
        .or_else(|| value["status"].as_str())
        .unwrap_or("unknown");
    format!("{name} · {}", status.replace('_', " "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_refresh_waits_for_checks_and_respects_manual_log_retries() {
        let mut runs = Runs::default();
        assert!(runs.settled());
        runs.report = Some(Load::Ready(Err(io::Error::other("offline"))));
        assert!(!runs.settled());
        runs.report = None;
        runs.details = Some((
            2,
            Load::Pending(Job::start(&egui::Context::default(), || Ok(Value::Null))),
        ));
        assert!(!runs.settled());
        runs.details = Some((2, Load::Ready(Err(io::Error::other("retry")))));
        assert!(!runs.settled());
        runs.details = Some((2, Load::Ready(Ok(Value::Null))));
        assert!(runs.settled());
    }
    #[test]
    fn expanded_checks_show_annotations_jobs_and_steps_and_keep_logs_folded() {
        use egui_kittest::kittest::Queryable;
        let data = serde_json::json!({
            "title":"Lint failed",
            "annotations":[{"path":"src/lib.rs","startLine":23,"message":"Unused import"}],
            "jobs":[{"id":14,"name":"Linux","conclusion":"failure",
                "steps":[{"name":"Lint","conclusion":"failure"}],"logTail":"short log"}]
        });
        let mut ui = egui_kittest::Harness::builder()
            .with_size(egui::vec2(700.0, 450.0))
            .build_ui(move |ui| render(ui, &data));
        ui.get_by_label("src/lib.rs:23");
        ui.get_by_label("Linux · failure");
        ui.get_by_label("Lint · failure");
        assert!(ui.query_by_label("short log").is_none());
        ui.get_by_label("Log excerpt · job 14").click();
        ui.run_steps(10);
        ui.get_by_label("short log");
    }

    #[test]
    fn status_ids_are_not_check_runs_and_only_web_links_open() {
        assert_eq!(run_ids("status", 11, None), None);
        assert_eq!(run_ids("check_suite", 14, Some(44)), Some((None, Some(44))));
        assert_eq!(
            run_ids("check_run", 12, Some(99)),
            Some((Some(12), Some(99)))
        );
        assert_eq!(
            link(Some("https://example.org/a")).as_deref(),
            Some("https://example.org/a")
        );
        assert!(link(Some("file:///private")).is_none());
        assert!(link(Some("https://user@example.org/")).is_none());
    }
}
