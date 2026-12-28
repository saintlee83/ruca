//! One immutable revision can be viewed in the drawer and in its own tab.
//! The display state of each surface stays independent.
use super::{Action, Destination, REFRESH, Row, kind_name, preview::Document, size, title};
use crate::{controls, icons::Icon, job::Job, reach::glance, theme};
use eframe::egui::{self, RichText, Ui};
use ruca_artifacts::Artifacts;
use ruca_workspace::reach;
use std::{io, path::Path, rc::Rc, sync::Arc, time::Instant};

#[derive(Clone)]
pub(crate) struct Reader {
    pub(super) row: Row,
    pub(super) document: Arc<Document>,
    store: Arc<Artifacts>,
    source: bool,
    page: usize,
    checked: Instant,
    /// Finds out whether this revision is gone.
    looking: Option<Rc<Job<bool>>>,
    last_seen: Option<u64>,
    unavailable: bool,
}

impl Reader {
    pub(super) fn new(store: Arc<Artifacts>, row: Row, document: Arc<Document>) -> Self {
        Self {
            row,
            document,
            store,
            source: false,
            page: 0,
            checked: Instant::now(),
            looking: None,
            last_seen: None,
            unavailable: false,
        }
    }

    pub(crate) fn title(&self) -> String {
        if self.unavailable {
            return "Artifact unavailable".into();
        }
        format!("{} · Artifact", title(&self.row))
    }

    pub(crate) fn same(&self, other: &Self) -> bool {
        !self.unavailable
            && self.row.slug == other.row.slug
            && self.row.revision == other.row.revision
    }

    pub(crate) fn tab(&mut self, ui: &mut Ui, workspace: &Path) -> bool {
        let mut back = false;
        // Recheck immediately on return, including after revocation from
        // the drawer while this private tab was out of view.
        let pass = ui.ctx().cumulative_pass_nr();
        let returned = self
            .last_seen
            .replace(pass)
            .is_none_or(|old| pass.saturating_sub(old) > 1);
        let due = self.looking.is_none() && self.checked.elapsed() >= REFRESH;
        if !self.unavailable && (returned || due) {
            self.looking = Some(Rc::new(self.look(ui.ctx(), workspace)));
        }
        let ended = self.looking.as_ref().and_then(|job| match returned {
            true => job.settle(glance()),
            false => job.poll(),
        });
        if let Some(gone) = ended {
            (self.looking, self.checked) = (None, Instant::now());
            // One failed look says nothing about it: the next one does.
            self.unavailable |= gone.unwrap_or(false);
        }
        egui::Frame::new().inner_margin(16).show(ui, |ui| {
            if self.unavailable {
                controls::empty_state(ui, "This revision is no longer available.");
                back = ui.button("Back to Artifacts").clicked();
            } else {
                if self.looking.is_none() {
                    let next = REFRESH.saturating_sub(self.checked.elapsed());
                    ui.ctx().request_repaint_after(next);
                }
                back = self.show(ui, true).0;
            }
        });
        back
    }

    fn look(&self, ctx: &egui::Context, workspace: &Path) -> Job<bool> {
        let (store, row) = (self.store.clone(), self.row.clone());
        let workspace = workspace.to_owned();
        Job::start(ctx, move || {
            reach::answers(&workspace)?;
            if matches!(store.directory_is_current(&workspace), Ok(false)) {
                return Ok(true);
            }
            match store.show(&row.slug) {
                Ok(now) => Ok(now.revision != row.revision),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
                Err(e) => Err(e),
            }
        })
    }

    pub(super) fn show(&mut self, ui: &mut Ui, tab: bool) -> (bool, Option<Action>) {
        let p = theme::palette(ui.ctx());
        let mut close = false;
        let mut action = None;
        ui.push_id(
            ("artifact-view", &self.row.slug, self.row.revision, tab),
            |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [(ui.available_width() - 36.).max(12.), 24.],
                        egui::Label::new(RichText::new(title(&self.row)).size(16.).strong())
                            .truncate(),
                    )
                    .on_hover_text(title(&self.row));
                    close = if tab {
                        controls::small_icon_button(ui, Icon::ArrowLeft, "Back to Artifacts")
                            .clicked()
                    } else {
                        controls::small_icon_button(ui, Icon::Close, "Close artifact").clicked()
                    };
                });
                ui.add(
                    egui::Label::new(
                        RichText::new(&self.row.file_name)
                            .monospace()
                            .size(12.)
                            .weak(),
                    )
                    .truncate(),
                )
                .on_hover_text(&self.row.file_name);
                ui.label(
                    RichText::new(format!(
                        "{} · {} · revision {}",
                        kind_name(&self.row.content_type),
                        size(self.row.byte_size),
                        self.row.revision
                    ))
                    .weak()
                    .size(12.),
                );
                ui.label(
                    RichText::new(format!("Updated {}", self.row.updated_at))
                        .size(12.)
                        .weak(),
                )
                .on_hover_text(format!("Created {}", self.row.created_at));
                ui.horizontal_wrapped(|ui| {
                    if let Some(choice) = controls::segmented(
                        ui,
                        self.source,
                        &[(false, "Preview"), (true, "Source")],
                    ) {
                        self.source = choice;
                    }
                    if controls::small_icon_button(ui, Icon::Copy, "Copy source").clicked() {
                        crate::toast::copy(ui.ctx(), self.document.source.clone(), "artifact");
                    }
                    if controls::small_icon_button(ui, Icon::named("Hash"), "Copy artifact ID")
                        .clicked()
                    {
                        crate::toast::copy(ui.ctx(), self.row.slug.clone(), "artifact ID");
                    }
                    if !tab {
                        if controls::small_icon_button(ui, Icon::Globe, "Open in Ruca Browser")
                            .clicked()
                        {
                            action = Some(Action::Read(self.row.clone(), Destination::Browser));
                        }
                        if ui
                            .small_button(RichText::new("Delete artifact").color(p.destructive))
                            .clicked()
                        {
                            action = Some(Action::Delete(self.row.clone()));
                        }
                    }
                });
                ui.separator();
                self.document.show(ui, self.source, &mut self.page);
            },
        );
        (close, action)
    }
}
