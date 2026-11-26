//! The open issues of the project's GitHub repository, and a worktree started from one.

use crate::controls::{self, RowFill};
use crate::job::Job;
use crate::theme;
use eframe::egui::{self, Margin, pos2};
use ruca_workspace::github::issues::{Action, State, run};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// The issues listed; the rest are a search on GitHub away.
const LIMIT: u16 = 100;
/// The longest prompt an issue turns into: it travels as one argument of the agent's command.
const PROMPT_LIMIT: usize = 16 * 1024;

#[derive(Debug, PartialEq)]
struct Issue {
    number: u64,
    title: String,
    body: String,
    author: String,
    labels: Vec<String>,
}

/// Reads the rows GitHub lists: number, title, body, author and label names.
fn parse(listing: &Value) -> Vec<Issue> {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let items = listing["items"].as_array().map_or(&[][..], Vec::as_slice);
    items
        .iter()
        .filter_map(|item| {
            Some(Issue {
                number: item["number"].as_u64()?,
                title: text(&item["title"]),
                body: text(&item["body"]),
                author: text(&item["user"]["login"]),
                labels: item["labels"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|label| text(&label["name"]))
                    .collect(),
            })
        })
        .collect()
}

/// What a worktree for an issue starts with.
#[derive(Debug, PartialEq)]
pub struct Start {
    pub branch: String,
    pub prompt: String,
}

/// `issue-12-the-first-words-of-the-title`, in letters Git takes anywhere.
fn branch_name(number: u64, title: &str) -> String {
    let mut name = format!("issue-{number}");
    let words = title
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty());
    for word in words {
        if name.len() + word.len() >= 48 {
            break;
        }
        name.push('-');
        name.push_str(&word.to_ascii_lowercase());
    }
    name
}

fn start(issue: &Issue) -> Start {
    let mut prompt = format!(
        "Work on GitHub issue #{}: {}\n\n{}",
        issue.number, issue.title, issue.body
    );
    if prompt.len() > PROMPT_LIMIT {
        let mut end = PROMPT_LIMIT;
        while !prompt.is_char_boundary(end) {
            end -= 1;
        }
        prompt.truncate(end);
    }
    Start {
        branch: branch_name(issue.number, &issue.title),
        prompt: prompt.trim_end().to_owned(),
    }
}

pub(super) struct Issues {
    pub path: PathBuf,
    rows: Vec<Issue>,
    /// The issue being read, by its place in `rows`.
    open: Option<usize>,
    pending: Option<Job<Vec<Issue>>>,
    error: Option<String>,
}

impl Issues {
    pub fn open(path: &Path, ctx: &egui::Context) -> Self {
        let mut pane = Self {
            path: path.to_owned(),
            rows: vec![],
            open: None,
            pending: None,
            error: None,
        };
        pane.reload(ctx);
        pane
    }

    pub fn reload(&mut self, ctx: &egui::Context) {
        self.error = None;
        let path = self.path.clone();
        self.pending = Some(Job::start(ctx, move || {
            let list = Action::List {
                state: State::Open,
                page: 1,
                limit: LIMIT,
            };
            run(&path, list).map(|listing| parse(&listing))
        }));
    }

    /// Draws the list or the open issue. Reports a worktree to start from one.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        markdown: &mut egui_commonmark::CommonMarkCache,
    ) -> Option<Start> {
        let p = theme::palette(ui.ctx());
        if let Some(result) = self.pending.as_ref().and_then(|job| job.poll()) {
            self.pending = None;
            self.open = None;
            match result {
                Ok(rows) => self.rows = rows,
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        let busy = self.pending.is_some();
        let mut started = None;
        let (back, refresh) = controls::toolbar(ui, p.card, |ui| {
            let back = self.open.is_some() && controls::ghost_button(ui, true, "Issues").clicked();
            if let Some(issue) = self.open.and_then(|at| self.rows.get(at)) {
                ui.label(egui::RichText::new(format!("#{}", issue.number)).size(13.0));
                if controls::primary_button(ui, true, "Start workspace").clicked() {
                    started = Some(start(issue));
                }
            } else {
                controls::category(ui, "Open issues");
            }
            let refresh = ui
                .with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_enabled_ui(!busy, |ui| {
                        controls::icon_button(ui, crate::icons::Icon::Refresh, "Refresh issues")
                            .clicked()
                    })
                    .inner
                })
                .inner;
            (back, refresh)
        });
        if back {
            self.open = None;
        }
        if refresh {
            self.reload(ui.ctx());
        }
        if let Some(error) = &self.error {
            egui::Frame::new()
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| ui.colored_label(p.destructive, error));
        }
        if busy {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| ui.spinner());
            return None;
        }
        if let Some(issue) = self.open.and_then(|at| self.rows.get(at)) {
            egui::ScrollArea::vertical()
                .id_salt(("issue", issue.number))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    controls::column(ui, 820.0, |ui| {
                        ui.add_space(16.0);
                        ui.heading(&issue.title);
                        let mut facts = vec![format!("opened by {}", issue.author)];
                        facts.extend(issue.labels.iter().cloned());
                        ui.label(
                            egui::RichText::new(facts.join(" · "))
                                .size(12.5)
                                .color(p.muted_foreground),
                        );
                        ui.add_space(8.0);
                        egui_commonmark::CommonMarkViewer::new().show(ui, markdown, &issue.body);
                        ui.add_space(16.0);
                    });
                });
            return started;
        }
        if self.rows.is_empty() && self.error.is_none() {
            controls::empty_state(ui, "No open issues.");
        }
        let fill = RowFill {
            hover: p.hover(p.background),
            current: p.accent,
        };
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(Margin::symmetric(8, 8))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        for (at, issue) in self.rows.iter().enumerate() {
                            let label = format!("#{} {}", issue.number, issue.title);
                            let (rect, row) = controls::row(ui, 30.0, false, true, fill, &label);
                            let middle = rect.center().y;
                            let mut x = rect.left() + 10.0;
                            x += controls::text(
                                ui,
                                pos2(x, middle),
                                rect.right() - x,
                                &format!("#{}", issue.number),
                                theme::mono(12.0),
                                p.muted_foreground,
                            ) + 10.0;
                            let labels = issue.labels.join(" · ");
                            let reserved = (rect.width() * 0.3).min(240.0);
                            x += controls::text(
                                ui,
                                pos2(x, middle),
                                rect.right() - x - reserved - 10.0,
                                &issue.title,
                                theme::sans(13.0),
                                p.foreground,
                            ) + 12.0;
                            controls::text(
                                ui,
                                pos2(x, middle),
                                rect.right() - x - 10.0,
                                &labels,
                                theme::sans(12.0),
                                p.muted_foreground,
                            );
                            if row.clicked() {
                                self.open = Some(at);
                            }
                        }
                    });
            });
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_issue_becomes_a_branch_name_and_a_first_prompt() {
        let listing = serde_json::json!({"items": [
            {"number": 12, "title": "Fix: the “Save” button — crashes on ünïcode paths!",
             "body": "Steps:\n1. open\n", "user": {"login": "ada"},
             "labels": [{"name": "bug"}, {"name": "editor"}]},
            {"title": "no number"},
            {"number": 13, "title": "Empty", "body": null, "user": null, "labels": []},
        ], "nextPage": null});
        let issues = parse(&listing);
        assert_eq!(issues.len(), 2);
        assert_eq!(issues[0].labels, ["bug", "editor"]);
        assert_eq!(issues[0].author, "ada");
        let started = start(&issues[0]);
        assert_eq!(
            started.branch,
            "issue-12-fix-the-save-button-crashes-on-n-code"
        );
        assert!(
            started
                .prompt
                .starts_with("Work on GitHub issue #12: Fix: the")
        );
        assert!(started.prompt.ends_with("Steps:\n1. open"));
        assert_eq!(start(&issues[1]).branch, "issue-13-empty");
        assert_eq!(start(&issues[1]).prompt, "Work on GitHub issue #13: Empty");
        // A long body is cut on a character, not in the middle of one.
        let long = Issue {
            number: 1,
            title: "t".into(),
            body: "é".repeat(PROMPT_LIMIT),
            author: String::new(),
            labels: vec![],
        };
        assert!(start(&long).prompt.len() <= PROMPT_LIMIT);
    }
}
