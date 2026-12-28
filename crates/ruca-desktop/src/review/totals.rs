//! Orca's count of the lines the shown scope adds and removes, told apart into source, tests and
//! generated files.
use super::*;
use ruca_workspace::comparison::numstat::{Against, Counted, Lines, Totals, changed};

/// The count of the working tree, for one status and what it is compared with.
#[derive(Default)]
pub(super) struct Counting {
    asked: Option<(u64, Against)>,
    reading: Option<Job<(Option<Totals>, Counted)>>,
    counted: Counted,
    totals: Option<Totals>,
}

impl Counting {
    #[cfg(test)]
    pub(super) fn busy(&self) -> bool {
        self.reading.is_some()
    }

    /// Counts again after each status, one read at a time. The last count stays meanwhile.
    pub(super) fn poll(
        &mut self,
        ctx: &egui::Context,
        worktree: &Path,
        (generation, status): (u64, &Status),
        against: Against,
    ) -> Option<&Totals> {
        if self.asked.as_ref().is_some_and(|(_, was)| *was != against) {
            self.totals = None;
            self.reading = None;
        }
        if let Some(result) = self.reading.as_ref().and_then(Job::poll) {
            self.reading = None;
            match result {
                Err(_) if reach::silent(worktree) => self.asked = None,
                result => (self.totals, self.counted) = result.unwrap_or_default(),
            }
        }
        let asked = (generation, against);
        if self.reading.is_none() && self.asked.as_ref() != Some(&asked) {
            let against = asked.1.clone();
            self.asked = Some(asked);
            let untracked = status.unstaged.iter().filter(|entry| entry.code == 'U');
            let untracked: Vec<_> = untracked.map(|entry| entry.path.clone()).collect();
            let path = worktree.to_owned();
            let mut counted = std::mem::take(&mut self.counted);
            self.reading = Some(Job::on(ctx, worktree, move || {
                Ok((changed(&path, &against, &untracked, &mut counted)?, counted))
            }));
        }
        self.totals.as_ref()
    }
}

/// The count, and pointed at, how it splits.
pub(super) fn chip(ui: &mut Ui, totals: &Totals) {
    let all = totals.all();
    if all == Lines::default() {
        return;
    }
    let p = theme::palette(ui.ctx());
    let pair = |lines: Lines| {
        let mut text = egui::text::LayoutJob::default();
        for (said, color) in [
            (format!("+{}", lines.added), p.git_added),
            (format!(" −{}", lines.removed), p.git_deleted),
        ] {
            text.append(
                &said,
                0.0,
                egui::TextFormat::simple(theme::mono(11.5), color),
            );
        }
        text
    };
    let shown = ui.add(egui::Label::new(pair(all)).sense(egui::Sense::hover()));
    // Orca has the split in the name too: the panel only opens under a pointer.
    let said = |lines: Lines| {
        let count = |n| format!("{n} line{}", if n == 1 { "" } else { "s" });
        format!(
            "{} added, {} deleted",
            count(lines.added),
            count(lines.removed)
        )
    };
    let mut name = said(all);
    for (kind, lines) in [("test code", totals.tests), ("generated", totals.generated)] {
        if lines != Lines::default() {
            name += &format!(" — {kind}: {}", said(lines));
        }
    }
    ui.ctx().accesskit_node_builder(shown.id, |node| {
        node.set_role(egui::accesskit::Role::Group);
        node.set_label(name);
        node.clear_value();
    });
    shown.on_hover_ui(|ui| {
        ui.strong("Code breakdown");
        egui::Grid::new("code-breakdown")
            .num_columns(2)
            .spacing(vec2(24.0, 4.0))
            .show(ui, |ui| {
                let mut kinds = vec![("Source", totals.source), ("Tests", totals.tests)];
                if totals.generated != Lines::default() {
                    kinds.push(("Generated", totals.generated));
                }
                for (kind, lines) in kinds {
                    ui.weak(kind);
                    ui.label(pair(lines));
                    ui.end_row();
                }
            });
    });
}
