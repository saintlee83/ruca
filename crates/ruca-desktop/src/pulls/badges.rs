//! Keep one optional batch tied to the page that requested it. A failure
//! leaves every PR usable through the same explicit Checks action.
use super::{Job, Row, controls, egui, pos2, theme};
use crate::checks_panel::Status;
use ruca_workspace::github::badges::{self, Badges, Outcome};
use std::path::Path;

#[derive(Default)]
pub(super) struct Page {
    pending: Option<Job<Badges>>,
    data: Badges,
}

impl Page {
    pub(super) fn start(&mut self, ctx: &egui::Context, path: &Path, rows: &[Row]) {
        *self = Self::default();
        let Some(repo) = rows.first().and_then(|row| row.repo.clone()) else {
            return;
        };
        if rows.iter().any(|row| row.repo.as_deref() != Some(&repo)) {
            return;
        }
        let entries = rows
            .iter()
            .map(|row| (row.number, row.head.clone()))
            .collect::<Vec<_>>();
        let root = path.to_owned();
        self.pending = Some(Job::start(ctx, move || {
            badges::for_page(&root, &repo, &entries)
        }));
    }

    pub(super) fn poll(&mut self) {
        if let Some(reply) = self.pending.as_ref().and_then(Job::poll) {
            self.pending = None;
            self.data = reply.unwrap_or_default();
        }
    }

    pub(super) fn head(&self, row: &Row) -> Option<String> {
        row.head
            .clone()
            .or_else(|| self.data.get(&row.number).map(|badge| badge.head.clone()))
    }

    pub(super) fn button(
        &self,
        ui: &mut egui::Ui,
        row: &Row,
        response: &egui::Response,
        rect: &mut egui::Rect,
    ) -> bool {
        let p = theme::palette(ui.ctx());
        let result = self.data.get(&row.number).filter(|badge| {
            row.head
                .as_ref()
                .is_none_or(|head| head.eq_ignore_ascii_case(&badge.head))
        });
        let (label, ink) = match result.map(|b| b.outcome) {
            Some(Outcome::Passing) => ("Passing", p.status_success),
            Some(Outcome::Failing) => ("Failing", p.destructive),
            Some(Outcome::Pending) => ("Pending", p.status_warning),
            Some(Outcome::None) => ("No checks", p.muted_foreground),
            None if self.pending.is_some() => ("Loading…", p.muted_foreground),
            None => ("Checks", p.muted_foreground),
        };
        let width = (rect.width() * 0.24).clamp(45., 82.);
        let at = egui::Rect::from_center_size(
            pos2(rect.right() - 8. - width / 2., rect.center().y),
            egui::vec2(width, 20.),
        );
        let hit = ui.interact(at, response.id.with("pull-checks"), egui::Sense::click());
        hit.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Button,
                true,
                format!("Checks for #{} · {label}", row.number),
            )
        });
        ui.painter().rect_filled(
            at,
            10,
            ink.gamma_multiply(if hit.hovered() { 0.2 } else { 0.09 }),
        );
        let text = controls::truncated(ui, label, theme::sans(11.5), ink, width - 10.);
        ui.painter()
            .galley(at.center() - text.size() / 2., text, ink);
        rect.set_right(at.left() - 5.);
        hit.on_hover_text("Open pull request checks").clicked()
    }
}

impl Status {
    pub(crate) fn from_rollup(outcome: Outcome) -> Option<Self> {
        match outcome {
            Outcome::Passing => Some(Self::Passing),
            Outcome::Failing => Some(Self::Failing),
            Outcome::Pending => Some(Self::Pending),
            Outcome::None => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};
    use ruca_workspace::github::badges::Badge;
    #[test]
    fn check_pills_are_revision_specific_and_have_independent_click_targets() {
        let mut page = Page::default();
        let sha = "a".repeat(40);
        page.data.insert(
            12,
            Badge {
                head: sha.clone(),
                outcome: Outcome::Passing,
                conflicting: false,
            },
        );
        let row = Row {
            author: String::new(),
            updated: String::new(),
            repo: Some("owner/project".into()),
            head: Some(sha),
            fork: false,
            number: 12,
            title: "test".into(),
            detail: String::new(),
        };
        let mut h = Harness::builder()
            .with_size(egui::vec2(430., 100.))
            .build_ui_state(
                |ui, state: &mut (Page, Row, bool, bool)| {
                    let (mut rect, response) =
                        ui.allocate_exact_size(egui::vec2(410., 30.), egui::Sense::click());
                    state.2 |= state.0.button(ui, &state.1, &response, &mut rect);
                    state.3 |= response.clicked();
                },
                (page, row, false, false),
            );
        h.run_steps(2);
        h.get_by_label("Checks for #12 · Passing").click();
        h.run_steps(2);
        assert!(h.state().2 && !h.state().3);
        h.state_mut().1.head = Some("b".repeat(40));
        h.run_steps(2);
        h.get_by_label("Checks for #12 · Checks");
        assert!(h.query_by_label("Checks for #12 · Passing").is_none());
    }
}
