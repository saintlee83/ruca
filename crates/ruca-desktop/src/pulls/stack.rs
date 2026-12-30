//! Orca's stack map: the pull requests of the GitHub stack the open one is in, the top one
//! first. It is read when it is unfolded, and stays while one goes from one to the next.

mod actions;
use crate::{
    controls::{self, RowFill},
    icons::{self, Icon},
    job::Job,
    theme,
};
use eframe::egui::{self, Rect, Ui, pos2, vec2};
use ruca_workspace::github::{
    badges::Outcome,
    pull_details::{
        Header,
        lifecycle::Standing,
        stack::{Decision, Member},
    },
};
use std::{io, path::Path};

const ROW: f32 = 26.0;

#[derive(Default)]
pub(super) struct Stack {
    open: bool,
    pub(super) actions: actions::Actions,
    /// The number of the stack, and its pull requests.
    rows: Option<(u64, Vec<Member>)>,
    /// They are shown until they have been read again.
    stale: bool,
    reading: Option<Job<Vec<Member>>>,
    error: Option<io::Error>,
    /// The number of another pull request to go to.
    pub chosen: Option<u64>,
}

/// Its state, then what holds it back, its checks and its review.
fn facts(member: &Member) -> Vec<&'static str> {
    let state = match member.standing {
        Standing::Merged => return vec!["merged"],
        Standing::Closed => return vec!["closed"],
        Standing::Draft => "draft",
        Standing::Open => "open",
    };
    let checks = match member.checks {
        Some(Outcome::Passing) => "checks passed",
        Some(Outcome::Failing) => "checks failed",
        Some(Outcome::Pending) => "checks pending",
        Some(Outcome::None) => "no checks",
        None => "checks unknown",
    };
    let review = member.review.map(|review| match review {
        Decision::Approved => "approved",
        Decision::ChangesRequested => "changes requested",
        Decision::Required => "review needed",
    });
    [
        Some(state),
        member.conflicting.then_some("conflicts"),
        Some(checks),
        review,
    ]
    .into_iter()
    .flatten()
    .collect()
}

impl Stack {
    /// The same rows, until they have been read again.
    pub(super) fn again(self) -> Self {
        Self {
            open: self.open,
            rows: self.rows,
            stale: true,
            ..Self::default()
        }
    }

    fn collect(&mut self, ctx: &egui::Context, path: &Path, header: &Header, stack: u64) {
        if self.rows.as_ref().is_some_and(|(of, _)| *of != stack) {
            self.rows = None;
        }
        let missing = self.rows.is_none() || self.stale;
        if missing && self.reading.is_none() && self.error.is_none() {
            self.stale = false;
            let (path, revision) = (path.to_owned(), header.revision.clone());
            self.reading = Some(Job::start(ctx, move || revision.stack(&path, stack)));
        }
        if let Some(read) = self.reading.as_ref().and_then(Job::poll) {
            self.reading = None;
            match read {
                Ok(members) => self.rows = Some((stack, members)),
                Err(error) => {
                    self.error = Some(error);
                    self.stale = true;
                }
            }
        }
    }

    /// `narrow` leaves out all but the first facts of a row, which its tooltip has.
    pub(super) fn show(&mut self, ui: &mut Ui, path: &Path, header: &Header, narrow: bool) {
        if !narrow && header.place().is_none() && !header.stacked() {
            self.actions.show(ui, path, header);
        }
        let Some(place) = header.place() else {
            return;
        };
        let p = theme::palette(ui.ctx());
        let fill = RowFill {
            hover: p.hover(if narrow { p.sidebar } else { p.background }),
            current: p.accent,
        };
        let icon = |ui: &Ui, x: f32, y: f32, icon: Icon| {
            let at = Rect::from_center_size(pos2(x, y), vec2(14.0, 14.0));
            icons::paint(ui.painter(), at, icon, p.muted_foreground);
        };
        let order = format!("{} of {} · {}", place.position, place.size, place.base);
        let name = format!("Stack #{}", place.stack);
        let label = if self.open { "Collapse" } else { "Expand" };
        let label = format!("{label} stack #{}, {order}", place.stack);
        let (rect, response) = controls::row(ui, ROW, false, true, fill, &label);
        let middle = rect.center().y;
        icon(ui, rect.left() + 15.0, middle, Icon::GitPullRequest);
        let fold = if self.open {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        };
        icon(ui, rect.right() - 13.0, middle, fold);
        let mut x = rect.left() + 28.0;
        let end = rect.right() - 24.0;
        x += controls::text(
            ui,
            pos2(x, middle),
            end - x,
            &name,
            theme::sans(12.5),
            p.foreground,
        ) + 8.0;
        let small = theme::sans(12.0);
        let ink = p.muted_foreground;
        controls::text(ui, pos2(x, middle), end - x, &order, small.clone(), ink);
        if response.on_hover_text(&label).clicked() {
            self.open = !self.open;
        }
        if !narrow && (self.open || self.actions.pending()) {
            self.actions.show(ui, path, header);
        }
        if !self.open {
            return;
        }
        self.collect(ui.ctx(), path, header, place.stack);
        if let Some((_, members)) = &self.rows {
            egui::ScrollArea::vertical()
                .id_salt("pull-request-stack")
                .max_height(ROW * 8.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for member in members {
                        let number = member.number;
                        let current = number == header.revision.number;
                        let facts = facts(member);
                        let all = facts.join(" · ");
                        let label = format!("#{number} {}", member.title);
                        let name = format!("{label}, {all}");
                        let (_, rect) = ui.allocate_space(vec2(ui.available_width(), ROW));
                        // By its number, so that a press does not open one that took its place.
                        let id = ui.id().with(number);
                        let state = [current, !current];
                        let response = controls::row_at(ui, id, rect, state, fill, &name);
                        let middle = rect.center().y;
                        let shown = if narrow {
                            facts[..facts.len().min(2)].join(" · ")
                        } else {
                            all.clone()
                        };
                        let width = (rect.width() * 0.45).min(330.0);
                        let shown = controls::truncated(ui, &shown, small.clone(), ink, width);
                        let size = shown.size();
                        let at = pos2(rect.right() - 8.0 - size.x, middle - size.y / 2.0);
                        ui.painter().galley(at, shown, ink);
                        let left = rect.left() + 8.0;
                        controls::text(
                            ui,
                            pos2(left, middle),
                            at.x - left - 8.0,
                            &label,
                            small.clone(),
                            p.foreground,
                        );
                        if response.on_hover_text(format!("{label}\n{all}")).clicked() {
                            self.chosen = Some(number);
                        }
                    }
                });
            if (members.len() as u64) < place.size {
                ui.weak(format!(
                    "GitHub described {} of the {} pull requests.",
                    members.len(),
                    place.size
                ));
            }
            let (_, rect) = ui.allocate_space(vec2(ui.available_width(), ROW));
            let middle = rect.center().y;
            icon(ui, rect.left() + 15.0, middle, Icon::GitBranch);
            let at = pos2(rect.left() + 28.0, middle);
            controls::text(ui, at, rect.right() - at.x, &place.base, small, ink);
        } else if self.reading.is_some() {
            crate::motion::spinner(ui);
        }
        // Under the rows, which must not move just before a click.
        if let Some(error) = &self.error {
            ui.colored_label(p.destructive, format!("Could not load the stack. {error}"));
            if controls::ghost_button(ui, true, "Retry stack").clicked() {
                self.error = None;
                ui.ctx().request_repaint();
            }
        }
    }
}

#[cfg(test)]
mod tests;
