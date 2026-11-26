use crate::controls::{self, RowFill};
use crate::diff::DiffView;
use crate::job::Job;
use crate::theme;
use eframe::egui::{self, Margin, pos2};
use ruca_workspace::{
    Changes,
    github::{PullAction, PullRequest, checks, pull_action, pull_diff, pulls},
    index::{GitInspect, inspect_git},
};
use std::path::{Path, PathBuf};

struct Patch {
    number: u64,
    truncated: bool,
    view: DiffView,
    /// The checks of the pull request's head, or why they could not be read.
    checks: Result<checks::Report, String>,
    checks_open: bool,
}

/// A pull request being written.
#[derive(Default)]
struct Draft {
    /// The checked-out branch, which the pull request offers.
    head: String,
    base: String,
    title: String,
    body: String,
    draft: bool,
}

/// From `git branch --list`: the checked-out branch, and the usual trunk when the
/// repository has one that is another branch. The trunk is a guess the form lets one change.
fn draft_branches(listing: &str) -> Option<(String, String)> {
    let name = |line: &str| line.get(2..)?.split_whitespace().next().map(str::to_owned);
    let head = listing
        .lines()
        .find(|line| line.starts_with("* "))
        .and_then(name)
        .filter(|head| !head.starts_with('('))?;
    let names: Vec<_> = listing.lines().filter_map(name).collect();
    let base = ["main", "master", "develop"]
        .into_iter()
        .find(|trunk| *trunk != head && names.iter().any(|name| name == trunk));
    Some((head, base.unwrap_or_default().to_owned()))
}

/// How a finished check ended, or how far an unfinished one is, in words for a row.
fn check_state(check: &checks::Check) -> &'static str {
    check.conclusion.unwrap_or(check.status)
}

/// "3 passed, 1 failed, 2 pending" for the counts that are not zero.
fn summarize(summary: &checks::Summary) -> String {
    // A check that waits for someone is counted as pending too.
    let pending = summary.pending.saturating_sub(summary.action_required);
    let counts = [
        (summary.passed, "passed"),
        (summary.failed, "failed"),
        (pending, "pending"),
        (summary.cancelled, "cancelled"),
        (summary.action_required, "waiting for action"),
        (summary.neutral, "neutral"),
    ];
    let parts: Vec<_> = counts
        .iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, what)| format!("{count} {what}"))
        .collect();
    if parts.is_empty() {
        "No checks".into()
    } else {
        parts.join(", ")
    }
}

pub(super) struct Pulls {
    pub path: PathBuf,
    rows: Vec<PullRequest>,
    patch: Option<Patch>,
    draft: Option<Draft>,
    pending: Option<Job<Reply>>,
    error: Option<String>,
}

enum Reply {
    List(Vec<PullRequest>),
    Diff(u64, Changes, Result<checks::Report, String>),
    /// The branch and the subject of its last commit, to start a pull request from.
    Draft(Draft),
    Created(u64),
}

impl Pulls {
    pub fn open(path: &Path, ctx: &egui::Context) -> Self {
        let mut pane = Self {
            path: path.to_owned(),
            rows: vec![],
            patch: None,
            draft: None,
            pending: None,
            error: None,
        };
        pane.load(None, ctx);
        pane
    }
    fn load(&mut self, number: Option<u64>, ctx: &egui::Context) {
        self.error = None;
        let path = self.path.clone();
        self.pending = Some(Job::start(ctx, move || match number {
            None => pulls(&path).map(Reply::List),
            Some(n) => pull_diff(&path, n).map(|diff| {
                // The diff is worth showing even when the checks cannot be read.
                let checks = checks::read(&path, n, None).map_err(|e| e.to_string());
                Reply::Diff(n, diff, checks)
            }),
        }));
    }

    /// Reads what a new pull request starts from: the checked-out branch and its last commit.
    fn start_draft(&mut self, ctx: &egui::Context) {
        self.error = None;
        let path = self.path.clone();
        self.pending = Some(Job::start(ctx, move || {
            let branches = inspect_git(&path, GitInspect::Branches)?;
            let (head, base) = draft_branches(&branches.text)
                .ok_or_else(|| std::io::Error::other("Check out a branch to offer."))?;
            let last = GitInspect::History {
                limit: 1,
                skip: 0,
                path: None,
            };
            // The log line runs the author into the subject; the commit itself sets the
            // message apart, indented under its headers.
            let log = inspect_git(&path, last)?;
            let commit = log.text.split(' ').next().unwrap_or_default();
            let shown = GitInspect::CommitDiff { commit, path: None };
            let shown = inspect_git(&path, shown)?;
            let subject = shown
                .text
                .lines()
                .find_map(|line| line.strip_prefix("    "));
            let title = subject.unwrap_or_default().trim().to_owned();
            Ok(Reply::Draft(Draft {
                head,
                base,
                title,
                ..Default::default()
            }))
        }));
    }

    fn create(&mut self, ctx: &egui::Context) {
        let Some(draft) = &self.draft else { return };
        self.error = None;
        let path = self.path.clone();
        let (head, base) = (draft.head.clone(), draft.base.trim().to_owned());
        let (title, body) = (draft.title.trim().to_owned(), draft.body.clone());
        let as_draft = draft.draft;
        self.pending = Some(Job::start(ctx, move || {
            let action = PullAction::Create {
                head: &head,
                base: &base,
                title: &title,
                body: &body,
                draft: as_draft,
            };
            let created = pull_action(&path, action)?;
            let number = created.get("number").and_then(|n| n.as_u64());
            number
                .map(Reply::Created)
                .ok_or_else(|| std::io::Error::other("GitHub did not name the pull request."))
        }));
    }
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }
    /// Reads the open pull request again, or the list when none is open.
    pub fn reload(&mut self, ctx: &egui::Context) {
        self.load(self.patch.as_ref().map(|patch| patch.number), ctx);
    }
    /// Draws the pane. Reports a page to open in the browser.
    pub fn show(&mut self, ui: &mut egui::Ui, split: bool) -> Option<String> {
        let p = theme::palette(ui.ctx());
        if let Some(job) = &self.pending {
            let Some(reply) = job.poll() else {
                ui.add_space(24.0);
                ui.vertical_centered(|ui| ui.spinner());
                return None;
            };
            self.pending = None;
            match reply {
                Ok(Reply::List(rows)) => self.rows = rows,
                Ok(Reply::Diff(number, patch, checks)) => {
                    self.patch = Some(Patch {
                        number,
                        truncated: patch.truncated,
                        view: DiffView::new(patch.text),
                        // Failed checks are what one opens the list for.
                        checks_open: checks
                            .as_ref()
                            .is_ok_and(|report| report.summary.failed > 0),
                        checks,
                    });
                }
                Ok(Reply::Draft(draft)) => self.draft = Some(draft),
                Ok(Reply::Created(number)) => {
                    self.draft = None;
                    self.load(Some(number), ui.ctx());
                }
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        if let Some(error) = &self.error {
            egui::Frame::new()
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| ui.colored_label(p.destructive, error));
        }
        if let Some(patch) = &mut self.patch {
            let back = controls::toolbar(ui, p.card, |ui| {
                let back = controls::ghost_button(ui, true, "Pull requests").clicked();
                ui.label(egui::RichText::new(format!("#{}", patch.number)).size(13.0));
                back
            });
            if back {
                self.patch = None;
                return None;
            }
            let fill = RowFill {
                hover: p.hover(p.background),
                current: p.accent,
            };
            let mut ask = None;
            match &patch.checks {
                Ok(report) => {
                    let label = format!("Checks: {}", summarize(&report.summary));
                    let (rect, row) = controls::row(ui, 28.0, false, true, fill, &label);
                    controls::text(
                        ui,
                        pos2(rect.left() + 12.0, rect.center().y),
                        rect.width() - 24.0,
                        &label,
                        theme::sans(12.5),
                        if report.summary.failed > 0 {
                            p.destructive
                        } else {
                            p.foreground
                        },
                    );
                    if row.clicked() {
                        patch.checks_open = !patch.checks_open;
                    }
                    if patch.checks_open {
                        egui::ScrollArea::vertical()
                            .id_salt("checks")
                            .max_height(200.0)
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 1.0;
                                for check in &report.checks {
                                    let state = check_state(check);
                                    let label = format!("{}, {state}", check.name);
                                    let (rect, row) =
                                        controls::row(ui, 24.0, false, true, fill, &label);
                                    let middle = rect.center().y;
                                    let color = match state {
                                        "success" => p.status_success,
                                        "failure" | "timed_out" | "startup_failure" => {
                                            p.destructive
                                        }
                                        "queued" | "in_progress" | "pending" | "waiting"
                                        | "requested" => p.status_warning,
                                        _ => p.muted_foreground,
                                    };
                                    ui.painter().circle_filled(
                                        pos2(rect.left() + 18.0, middle),
                                        3.5,
                                        color,
                                    );
                                    let used = controls::text(
                                        ui,
                                        pos2(rect.left() + 30.0, middle),
                                        rect.width() - 140.0,
                                        &check.name,
                                        theme::sans(12.5),
                                        p.foreground,
                                    );
                                    controls::text(
                                        ui,
                                        pos2(rect.left() + 40.0 + used, middle),
                                        100.0,
                                        &state.replace('_', " "),
                                        theme::sans(12.0),
                                        p.muted_foreground,
                                    );
                                    // A check's page holds its log.
                                    if row.clicked()
                                        && let Some(url) = &check.url
                                    {
                                        ask = Some(url.clone());
                                    }
                                }
                            });
                    }
                }
                Err(error) => crate::review::notice(ui, &format!("Checks: {error}")),
            }
            if patch.truncated {
                crate::review::notice(ui, "Showing the first 256 KiB.");
            }
            patch.view.split = split;
            patch.view.show(ui);
            return ask;
        }
        if let Some(draft) = &mut self.draft {
            let mut create = false;
            let mut cancel = false;
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    controls::column(ui, 640.0, |ui| {
                        ui.spacing_mut().item_spacing.y = 8.0;
                        ui.add_space(16.0);
                        ui.heading("New pull request");
                        ui.label(
                            egui::RichText::new(format!(
                                "Offers {} as it is on GitHub: push it first.",
                                draft.head
                            ))
                            .size(13.0)
                            .color(p.muted_foreground),
                        );
                        let field = |ui: &mut egui::Ui, name: &str, text: &mut String| {
                            let label = ui.add(
                                egui::Label::new(egui::RichText::new(name).size(13.0))
                                    .selectable(false),
                            );
                            ui.add(egui::TextEdit::singleline(text).desired_width(f32::INFINITY))
                                .labelled_by(label.id);
                        };
                        field(ui, "Title", &mut draft.title);
                        field(ui, "Into branch", &mut draft.base);
                        let label = ui.add(
                            egui::Label::new(egui::RichText::new("Description").size(13.0))
                                .selectable(false),
                        );
                        ui.add(
                            egui::TextEdit::multiline(&mut draft.body)
                                .desired_rows(8)
                                .desired_width(f32::INFINITY),
                        )
                        .labelled_by(label.id);
                        ui.checkbox(&mut draft.draft, "Open as a draft");
                        ui.horizontal(|ui| {
                            let ready =
                                !draft.title.trim().is_empty() && !draft.base.trim().is_empty();
                            create = controls::primary_button(ui, ready, "Create pull request")
                                .clicked();
                            cancel = controls::ghost_button(ui, true, "Cancel").clicked();
                        });
                    });
                });
            if create {
                self.create(ui.ctx());
            } else if cancel {
                self.draft = None;
                self.error = None;
            }
            return None;
        }
        let new = controls::toolbar(ui, p.card, |ui| {
            controls::ghost_button(ui, true, "New pull request").clicked()
        });
        if new {
            self.start_draft(ui.ctx());
        }
        if self.rows.is_empty() && self.error.is_none() {
            controls::empty_state(ui, "No open pull requests.");
        }
        let fill = RowFill {
            hover: p.hover(p.background),
            current: p.accent,
        };
        let mut selection = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(Margin::symmetric(8, 8))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        for row in &self.rows {
                            let label = format!("#{} {}", row.number, row.title);
                            let (rect, response) =
                                controls::row(ui, 30.0, false, true, fill, &label);
                            let middle = rect.center().y;
                            let mut x = rect.left() + 10.0;
                            x += controls::text(
                                ui,
                                pos2(x, middle),
                                rect.right() - x,
                                &format!("#{}", row.number),
                                theme::mono(12.0),
                                p.muted_foreground,
                            ) + 10.0;
                            let branches = format!("{} → {}", row.head_ref_name, row.base_ref_name);
                            let reserved = (rect.width() * 0.35).min(260.0);
                            x += controls::text(
                                ui,
                                pos2(x, middle),
                                rect.right() - x - reserved - 10.0,
                                &row.title,
                                theme::sans(13.0),
                                p.foreground,
                            ) + 12.0;
                            controls::text(
                                ui,
                                pos2(x, middle),
                                rect.right() - x - 10.0,
                                &branches,
                                theme::sans(12.0),
                                p.muted_foreground,
                            );
                            if response.on_hover_text(branches).clicked() {
                                selection = Some(row.number);
                            }
                        }
                    });
            });
        if let Some(n) = selection {
            self.load(Some(n), ui.ctx());
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checks_line_counts_only_what_there_is() {
        let mut summary = checks::Summary::default();
        assert_eq!(summarize(&summary), "No checks");
        (summary.passed, summary.failed, summary.pending) = (3, 1, 2);
        assert_eq!(summarize(&summary), "3 passed, 1 failed, 2 pending");
        (summary.pending, summary.action_required) = (5, 3);
        assert_eq!(
            summarize(&summary),
            "3 passed, 1 failed, 2 pending, 3 waiting for action"
        );

        let listing = "  develop 1a2b work\n* feature 1a2b more\n  master 1a2b init\n";
        let branches = draft_branches(listing).unwrap();
        assert_eq!(branches, ("feature".into(), "master".into()));
        // On the trunk itself there is no other branch to guess.
        assert_eq!(draft_branches("* main 1a2b init\n").unwrap().1, "");
        assert_eq!(
            draft_branches("* (HEAD detached at 1a2b) 1a2b init\n"),
            None
        );
    }
}
