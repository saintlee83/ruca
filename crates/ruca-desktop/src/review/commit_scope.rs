//! Orca's scope of one commit: a menu with the commits of the branch, and the files of the one
//! picked. A commit cannot change, so its rows only open diffs.
use super::*;
use ruca_workspace::comparison::{
    Base,
    branch::{self, Commits},
    numstat,
};

/// Older commits of a branch are left to the Git Graph.
const MOST: usize = 200;
/// Orca filters a list longer than this.
const SHORT: usize = 10;

/// What the menu's commits were read for.
#[derive(Clone, PartialEq)]
struct Asked {
    generation: u64,
    branch: String,
    base: Base,
    /// The commit shown, which the branch may have lost.
    picked: Option<String>,
}

struct Picked {
    row: history::Row,
    files: Option<io::Result<numstat::Commit>>,
    reading: Option<Job<numstat::Commit>>,
}

#[derive(Default)]
pub(super) struct CommitScope {
    picked: Option<Picked>,
    commits: Option<io::Result<Commits>>,
    asked: Option<Asked>,
    /// The commits, and whether the branch still has the one picked.
    reading: Option<Job<(Commits, bool)>>,
    filter: String,
}

/// What a click on the files of the commit asks for.
pub(super) enum Ask {
    /// The whole commit, by its ID.
    Commit(String),
    Row(Activation),
}

fn short(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

fn details(row: &history::Row) -> String {
    let day = row.date.get(..10).unwrap_or(&row.date);
    format!("{} · {} · {day}", short(&row.id), row.author)
}

fn subject(row: &history::Row) -> &str {
    if row.subject.is_empty() {
        "No message"
    } else {
        &row.subject
    }
}

impl CommitScope {
    #[cfg(test)]
    pub(super) fn busy(&self) -> bool {
        let files = self.picked.as_ref().and_then(|p| p.reading.as_ref());
        self.reading.is_some() || files.is_some()
    }

    pub(super) fn shown(&self) -> bool {
        self.picked.is_some()
    }

    pub(super) fn leave(&mut self) {
        self.picked = None;
    }

    pub(super) fn totals(&self) -> Option<&numstat::Totals> {
        let files = self.picked.as_ref()?.files.as_ref()?;
        files.as_ref().ok()?.totals.as_ref()
    }

    fn pick(&mut self, ctx: &egui::Context, worktree: &Path, row: history::Row) {
        let (path, id) = (worktree.to_owned(), row.id.clone());
        self.picked = Some(Picked {
            row,
            files: None,
            reading: Some(Job::start(ctx, move || numstat::commit(&path, &id))),
        });
    }

    /// Reads the commits again after each status. The list stays on screen meanwhile, but not
    /// one of another branch or counted from another base.
    fn poll(
        &mut self,
        ctx: &egui::Context,
        worktree: &Path,
        generation: u64,
        branch: &str,
        base: &Base,
    ) {
        let asked = Asked {
            generation,
            branch: branch.to_owned(),
            base: base.clone(),
            picked: self.picked.as_ref().map(|picked| picked.row.id.clone()),
        };
        let other = |was: &Asked| (&was.branch, &was.base) != (&asked.branch, &asked.base);
        if self.asked.as_ref().is_some_and(other) {
            self.commits = None;
            self.reading = None;
        }
        if let Some(result) = self.reading.as_ref().and_then(Job::poll) {
            self.reading = None;
            // An answer about an earlier status, or another commit, says nothing about this one.
            let current = self.asked.as_ref() == Some(&asked);
            self.commits = Some(result.map(|(commits, still)| {
                if current
                    && !still
                    && let Some(gone) = self.picked.take()
                {
                    let id = short(&gone.row.id);
                    crate::toast::info(ctx, format!("Commit {id} is no longer on this branch."));
                }
                commits
            }));
        }
        if self.reading.is_none() && self.asked.as_ref() != Some(&asked) {
            let path = worktree.to_owned();
            self.asked = Some(asked.clone());
            self.reading = Some(Job::start(ctx, move || {
                let still = match &asked.picked {
                    Some(id) => branch::has(&path, id)?,
                    None => true,
                };
                Ok((branch::commits(&path, &asked.base, MOST)?, still))
            }));
        }
    }

    /// The button that opens the menu, beside the other scopes. Whether the Git Graph was asked
    /// for.
    pub(super) fn button(
        &mut self,
        ui: &mut Ui,
        worktree: &Path,
        generation: u64,
        branch: &str,
        base: &Base,
    ) -> bool {
        let button = ui
            .add(egui::Button::new("One commit…").selected(self.shown()))
            .on_hover_text("Show the files and changes of one commit");
        let (mut pick, mut graph) = (None, false);
        let menu = egui::Popup::menu(&button)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(300.0);
                pick = self.menu(ui);
                ui.separator();
                let older = controls::menu_item(ui, Icon::named("GitGraph"), "Older history");
                if older.on_hover_text("Open the Git Graph").clicked() {
                    graph = true;
                    ui.close();
                }
            });
        if menu.is_none() {
            self.filter.clear();
        }
        if let Some(row) = pick {
            self.pick(ui.ctx(), worktree, row);
        }
        if menu.is_some() || self.shown() {
            self.poll(ui.ctx(), worktree, generation, branch, base);
        }
        graph
    }

    fn menu(&mut self, ui: &mut Ui) -> Option<history::Row> {
        let p = theme::palette(ui.ctx());
        let commits = match &self.commits {
            None => {
                ui.weak("Loading commits…");
                return None;
            }
            Some(Err(error)) => {
                ui.label("Couldn't load commits.")
                    .on_hover_text(error.to_string());
                if ui.button("Retry").clicked() {
                    self.asked = None;
                }
                return None;
            }
            Some(Ok(commits)) => commits,
        };
        let title = if commits.on_top {
            "Commits on this branch"
        } else {
            "Recent commits"
        };
        ui.label(egui::RichText::new(title).size(11.0).weak());
        if commits.rows.len() > SHORT || !self.filter.is_empty() {
            ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .hint_text("Filter commits")
                    .desired_width(f32::INFINITY),
            );
        }
        let wanted = self.filter.trim().to_lowercase();
        let rows = commits.rows.iter();
        let rows: Vec<_> = rows
            .filter(|row| crate::history::matches(row, &wanted))
            .collect();
        if rows.is_empty() {
            ui.weak(match (wanted.is_empty(), commits.on_top) {
                (false, _) => "No matching commits",
                (true, true) => "No commits on this branch yet",
                (true, false) => "No commits yet",
            });
        }
        let picked = self.picked.as_ref().map(|picked| &picked.row.id);
        let fill = RowFill {
            hover: p.pill_hover(),
            current: p.accent,
        };
        let mut chosen = None;
        // As in the branch menu, the list says how tall it may get before it scrolls.
        egui::ScrollArea::vertical()
            .max_height(280.0)
            .min_scrolled_height(280.0)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                for row in rows {
                    let (title, detail) = (subject(row), details(row));
                    let label = format!("{title}, {detail}");
                    // By its commit: a refresh can move another one under the pointer.
                    let (rect, response) = ui
                        .push_id(&row.id, |ui| {
                            controls::row(ui, 36.0, picked == Some(&row.id), true, fill, &label)
                        })
                        .inner;
                    if !ui.is_rect_visible(rect) {
                        continue;
                    }
                    let width = rect.width() - 16.0;
                    let line = |y, text: &str, size, ink| {
                        let at = pos2(rect.left() + 8.0, rect.top() + y);
                        controls::text(ui, at, width, text, theme::sans(size), ink);
                    };
                    line(11.0, title, 13.0, p.foreground);
                    line(26.0, &detail, 11.0, p.muted_foreground);
                    if response.on_hover_text(title).clicked() {
                        chosen = Some(row.clone());
                        ui.close();
                    }
                }
                if commits.more && wanted.is_empty() {
                    ui.weak(format!("Only the latest {MOST} are listed."));
                }
            });
        chosen
    }

    /// Which commit is shown, and the way back.
    pub(super) fn heading(&mut self, ui: &mut Ui) {
        let Some(picked) = &self.picked else { return };
        let mut left = false;
        ui.horizontal(|ui| {
            left = controls::small_icon_button(ui, Icon::Close, "Leave this commit").clicked();
            let title = egui::RichText::new(subject(&picked.row))
                .size(13.0)
                .strong();
            ui.add(egui::Label::new(title).truncate())
                .on_hover_text(subject(&picked.row));
        });
        let mut detail = details(&picked.row);
        if let Some(Ok(commit)) = &picked.files
            && commit.parents > 1
        {
            detail += " · merge, compared with its first parent";
        }
        let detail = egui::RichText::new(detail).size(11.5).weak();
        ui.add(egui::Label::new(detail).wrap())
            .on_hover_text(&picked.row.id);
        if left {
            self.leave();
        }
    }
}

impl Review {
    /// The files of the commit that is shown.
    pub(super) fn commit_files(
        &mut self,
        ui: &mut Ui,
        worktree: &Path,
        show_tree: bool,
        active_file: Option<&file::View>,
    ) -> Option<Ask> {
        let picked = self.commit_scope.picked.as_mut()?;
        if let Some(result) = picked.reading.as_ref().and_then(Job::poll) {
            picked.reading = None;
            picked.files = Some(result);
            // The scope's numbers and heading are above, and drawn already.
            ui.ctx().request_repaint();
        }
        let id = picked.row.id.clone();
        let mut asked = None;
        let mut retry = false;
        egui::Frame::new()
            .inner_margin(Margin::symmetric(8, 6))
            .show(ui, |ui| match &picked.files {
                None => {
                    ui.weak("Loading files…");
                }
                Some(Err(error)) => {
                    ui.colored_label(ui.visuals().error_fg_color, "Couldn't load files.");
                    ui.label(egui::RichText::new(error.to_string()).size(12.0).weak());
                    retry = ui.button("Retry").clicked();
                }
                Some(Ok(commit)) => {
                    let mut files = numstat::files(&commit.list.text);
                    let total = match commit.totals {
                        Some(totals) => totals.files.to_string(),
                        None => format!("{}+", files.len()),
                    };
                    let wanted = self.filter.trim().to_lowercase();
                    file_rows::filter(&mut files, &wanted);
                    ui.horizontal(|ui| {
                        Self::fold_button(ui, &mut self.folded, "Files", "the commit's files");
                        controls::category(ui, "Files");
                        ui.weak(if wanted.is_empty() {
                            total
                        } else {
                            files.len().to_string()
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let all = "View the whole commit";
                            if controls::small_icon_button(ui, Icon::Diff, all).clicked() {
                                asked = Some(Ask::Commit(id.clone()));
                            }
                        });
                    });
                    if self.folded.contains("Files") {
                        return;
                    }
                    if files.is_empty() && !commit.list.truncated {
                        if wanted.is_empty() {
                            controls::empty_state(ui, "No file changes in this commit.");
                        } else {
                            let q = self.filter.trim();
                            controls::empty_state(ui, &format!("No changed files match \"{q}\""));
                        }
                        return;
                    }
                    let notes = self.notes.get(worktree).map_or(&[][..], Vec::as_slice);
                    let source = file::Source::Commit(id.clone());
                    let row = file_rows::show(
                        ui,
                        worktree,
                        &source,
                        &files,
                        show_tree,
                        active_file,
                        notes,
                    );
                    asked = row.map(Ask::Row).or(asked.take());
                    if commit.list.truncated || files.len() > MAX_ROWS {
                        ui.weak("Only the first part of the commit is shown.");
                    }
                }
            });
        if retry {
            let row = picked.row.clone();
            self.commit_scope.pick(ui.ctx(), worktree, row);
        }
        asked
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_answer_neither_ends_a_newer_scope_nor_fills_another_branch_s_menu() {
        let ctx = egui::Context::default();
        let row = history::Row {
            id: "a".repeat(40),
            ..Default::default()
        };
        let asked = |generation, branch: &str| Asked {
            generation,
            branch: branch.into(),
            base: Base::Primary,
            picked: Some(row.id.clone()),
        };
        // The branch of status 1 had lost the commit.
        let scope = || {
            let answer = Job::start(&ctx, || Ok((Commits::default(), false)));
            let answered = answer.settle(std::time::Duration::from_secs(10));
            CommitScope {
                picked: Some(Picked {
                    row: row.clone(),
                    files: None,
                    reading: None,
                }),
                asked: Some(asked(1, "topic")),
                reading: Some(Job::start(&ctx, || answered.unwrap())),
                ..Default::default()
            }
        };
        let poll = |scope: &mut CommitScope, generation, branch| {
            let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                scope.poll(&ctx, Path::new("/none"), generation, branch, &Base::Primary);
                if !scope.busy() {
                    break;
                }
                assert!(std::time::Instant::now() < until);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        let mut current = scope();
        poll(&mut current, 1, "topic");
        assert!(!current.shown());
        // By status 2 it may be back, and the read for that status decides.
        let mut newer = scope();
        poll(&mut newer, 2, "topic");
        assert!(newer.shown());
        let mut switched = scope();
        switched.commits = Some(Ok(Commits::default()));
        switched.poll(&ctx, Path::new("/none"), 1, "other", &Base::Primary);
        assert!(switched.commits.is_none() && switched.shown());
    }
}
