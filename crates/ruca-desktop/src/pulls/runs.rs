//! Only an explicit run selection can request check output or job logs.
mod rerun;

use super::summarize;
use crate::{controls, icons::Icon, job::Job, theme, toast};
use eframe::egui::{self, RichText, Ui};
use ruca_workspace::github::{
    checks::{Check, Report, details::RunSelection},
    pull_details::Revision,
};
use serde_json::Value;
use std::{
    io,
    path::Path,
    time::{Duration, Instant},
};

/// How often the visible tab reads unfinished checks again, like the Checks panel.
const EVERY: Duration = Duration::from_secs(30);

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
    /// When the shown report arrived, and the read that will replace it.
    read_at: Option<Instant>,
    fresh: Option<Job<Report>>,
    /// Read again now, although nothing is unfinished.
    due: bool,
    /// Why the shown report could not be read again, and when it arrived.
    unread: Option<(Instant, io::Error)>,
    details: Option<(Key, Load<Value>)>,
}

/// Names a check in every report of one head. A rerun gives its new attempt another ID.
type Key = (&'static str, u64);

fn key(check: &Check) -> Key {
    (check.kind, check.id)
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
    /// The same head after a visit elsewhere: its checks stay on show while they are read again.
    pub(super) fn again(mut self) -> Self {
        if !matches!(self.report, Some(Load::Ready(Ok(_)))) {
            return Self::default();
        }
        self.due = true;
        self
    }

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

    /// Reads the checks again while some are unfinished or a rerun was just requested.
    fn refresh(&mut self, ctx: &egui::Context, path: &Path, rev: &Revision, rerun: bool) {
        if let Some(result) = self.fresh.as_ref().and_then(Job::poll) {
            self.fresh = None;
            self.accept(ctx, path, rev, result);
        }
        let Some(Load::Ready(Ok(report))) = &self.report else {
            self.read_at = None;
            return;
        };
        let age = self.read_at.get_or_insert_with(Instant::now).elapsed();
        if self.fresh.is_some()
            || !rerun
                && !self.due
                && report
                    .checks
                    .iter()
                    .all(|check| check.status == "completed")
        {
            return;
        }
        if age < EVERY && !self.due {
            ctx.request_repaint_after(EVERY - age);
        } else {
            self.due = false;
            let (path, rev) = (path.to_owned(), rev.clone());
            self.fresh = Some(Job::start(ctx, move || rev.checks(&path)));
        }
    }

    fn accept(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        rev: &Revision,
        result: io::Result<Report>,
    ) {
        if let (Some((open, load)), Some(Load::Ready(Ok(old))), Ok(new)) =
            (&mut self.details, &self.report, &result)
        {
            let find = |report: &'_ Report| report.checks.iter().position(|c| key(c) == *open);
            let row = find(new).map(|at| &new.checks[at]);
            let outcome = |c: &Check| (c.status, c.conclusion, c.completed_at.clone());
            if row.map(outcome) != find(old).map(|at| outcome(&old.checks[at])) {
                match row.and_then(|row| fetch(ctx, path, rev, row)) {
                    Some(next) => *load = next,
                    None => self.details = None,
                }
            }
        }
        let read = self.read_at.take().unwrap_or_else(Instant::now);
        let since = self.unread.take().map_or(read, |(at, _)| at);
        match result {
            // A read that failed takes nothing off the screen.
            Err(error) if matches!(self.report, Some(Load::Ready(Ok(_)))) => {
                self.unread = Some((since, error));
            }
            result => self.report = Some(Load::Ready(result)),
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        header: &ruca_workspace::github::pull_details::Header,
        links: Option<&mut crate::issues::workspaces::Links>,
    ) -> Option<String> {
        let rev = &header.revision;
        let rerun = rerun::state(ui.ctx(), path, rev);
        let mut rerun = rerun.lock().unwrap();
        if rerun.finished() {
            *self = Self::default();
        }
        self.refresh(ui.ctx(), path, rev, rerun.recent());
        rerun.show_notice(ui);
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
                    if let Some((at, error)) = &self.unread {
                        let loading = self.fresh.is_some();
                        self.due |= crate::checks_panel::outdated(ui, *at, error, loading);
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(summarize(&report.summary));
                        ui.weak(format!("Head {}", &rev.head[..8]));
                        if let Some(links) = links
                            && report.head_sha == rev.head
                            && report.number == rev.number
                            && report
                                .checks
                                .iter()
                                .any(|c| matches!(c.conclusion, Some("failure" | "timed_out")))
                            && ui
                                .button("Fix checks with AI")
                                .on_hover_text(super::actions::FIX_CHECKS)
                                .clicked()
                        {
                            let prompt =
                                super::actions::failure_prompt(report.checks.iter().map(|check| {
                                    (
                                        check.name.as_str(),
                                        check.conclusion.unwrap_or(check.status),
                                    )
                                }));
                            let request = super::actions::Request::checks(header, prompt);
                            links.help =
                                Some(request.with_logs(report.checks.iter().map(|check| {
                                    let status = check.conclusion.unwrap_or(check.status);
                                    (
                                        check.name.as_str(),
                                        status,
                                        check.kind,
                                        check.id,
                                        check.workflow_run_id,
                                    )
                                })));
                        }
                        rerun.buttons(ui, path, header, report);
                    });
                    for check in &report.checks {
                        ui.separator();
                        if let Some(link) = ui
                            .push_id((check.kind, check.id), |ui| {
                                row(ui, path, rev, check, &mut self.details)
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
            ..Self::default()
        }
    }
}

fn row(
    ui: &mut Ui,
    path: &Path,
    rev: &Revision,
    check: &Check,
    details: &mut Option<(Key, Load<Value>)>,
) -> Option<String> {
    let p = theme::palette(ui.ctx());
    let status = check.conclusion.unwrap_or(check.status);
    let color = match status {
        "success" => p.status_success,
        "failure" | "timed_out" | "startup_failure" => p.destructive,
        "queued" | "in_progress" | "waiting" | "pending" | "action_required" => p.status_warning,
        _ => p.muted_foreground,
    };
    let active = details
        .as_ref()
        .is_some_and(|(open, _)| *open == key(check));
    let load = |ui: &Ui| fetch(ui.ctx(), path, rev, check).map(|job| (key(check), job));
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
    if let Some((open, data)) = details
        && *open == key(check)
    {
        match data.get() {
            None => {
                crate::motion::spinner(ui);
            }
            Some(Err(error)) => {
                if crate::issues::read_error(ui, error) {
                    *details = load(ui);
                }
            }
            Some(Ok(data)) => url = render(ui, data).or(url.take()),
        }
    }
    url
}

/// Everything here is untrusted text. Only checked web links of the check and its jobs open.
fn render(ui: &mut Ui, data: &Value) -> Option<String> {
    let mut url = None;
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
                if let Some(link) = link(job["url"].as_str())
                    && ui
                        .push_id(job["id"].as_u64(), |ui| ui.link("Open job on GitHub"))
                        .inner
                        .on_hover_text(&link)
                        .clicked()
                {
                    url = Some(link);
                }
                log(ui, job);
            }
            if empty {
                ui.weak("No additional details reported.");
            }
        });
    url
}

fn log(ui: &mut Ui, job: &Value) {
    if let Some(log) = job["logTail"].as_str() {
        ui.collapsing(format!("Log excerpt · job {}", job["id"]), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.weak("The end of the log and its earlier errors, up to 16 KB.");
                if controls::small_icon_button(ui, Icon::Copy, "Copy log excerpt").clicked() {
                    toast::copy(ui.ctx(), log, "log excerpt");
                }
            });
            egui::ScrollArea::both()
                .max_height(220.0)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(RichText::new(log).monospace().size(12.0))
                            .extend()
                            .selectable(true),
                    );
                });
        });
        return;
    }
    let problem = match (job["logState"].as_str(), job["logError"].as_str()) {
        (Some("empty"), _) => "No log output was returned.",
        (_, Some("expired")) => {
            "This log has expired. GitHub no longer keeps it. Rerun the job to get a new one."
        }
        (_, Some("denied")) => {
            "GitHub refused access to this log. Check that the selected account may read Actions in this repository and is within its API rate limit."
        }
        (Some("error"), _) => {
            "Couldn't load this log. Hide and inspect the run again, or open the job on GitHub."
        }
        (Some("not_requested"), _)
            if matches!(
                job["conclusion"].as_str(),
                Some("failure" | "timed_out" | "cancelled")
            ) =>
        {
            "This log was not requested. At most five failed job logs are loaded per check."
        }
        _ => return,
    };
    ui.weak(problem);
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
            ("check_run", 2),
            Load::Pending(Job::start(&egui::Context::default(), || Ok(Value::Null))),
        ));
        assert!(!runs.settled());
        runs.details = Some((
            ("check_run", 2),
            Load::Ready(Err(io::Error::other("retry"))),
        ));
        assert!(!runs.settled());
        runs.details = Some((("check_run", 2), Load::Ready(Ok(Value::Null))));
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
            .build_ui(move |ui| {
                render(ui, &data);
            });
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
