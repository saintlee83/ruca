//! Published HTML and Markdown snapshots for one physical workspace.
mod preview;
mod reader;
mod rows;

use crate::{Desktop, controls, icons::Icon, job::Job, reach::glance, theme, toast};
use base64::Engine;
use eframe::egui::{self, RichText, Ui};
pub(crate) use preview::Document;
pub(crate) use reader::Reader;
use ruca_artifacts::{Artifacts, MAX_BYTES, MAX_CHUNK, Metadata};
use ruca_sessions::chat::files::size;
use ruca_workspace::reach;
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

const SINCE: [(Option<u64>, &str); 4] = [
    (None, "Any time"),
    (Some(1), "Today"),
    (Some(7), "Past 7 days"),
    (Some(30), "Past 30 days"),
];
const DELETE_KEY: &str = "delete-artifact";
const REFRESH: Duration = Duration::from_secs(10);

type Row = Arc<Metadata>;
type Revisions = BTreeMap<String, u64>;
/// The store of the folder that is at a path now, and what it lists.
type Look = (Arc<Artifacts>, io::Result<Vec<Row>>);

enum Destination {
    Drawer,
    Browser,
    Clipboard,
}
enum Action {
    Read(Row, Destination),
    Delete(Row),
}

struct Pending {
    row: Row,
    destination: Destination,
    job: Job<Arc<Document>>,
}

#[derive(Default)]
pub(crate) struct ArtifactsPage {
    workspace: Option<PathBuf>,
    store: Option<Arc<Artifacts>>,
    listed: Vec<Row>,
    /// When the last look ended, unless another one is wanted now.
    loaded: Option<Instant>,
    looking: Option<Job<Look>>,
    error: Option<String>,
    /// Why the last automatic read of the list failed.
    unlisted: Option<String>,
    search: String,
    kind: Option<&'static str>,
    since: Option<u64>,
    picked: Revisions,
    open: Option<Reader>,
    pending: Option<Pending>,
    deleting: Revisions,
}

fn title(row: &Metadata) -> &str {
    row.title
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or(&row.file_name)
}

fn read_all(store: &Artifacts) -> io::Result<Vec<Row>> {
    let mut all = Vec::new();
    let mut cursor = None;
    loop {
        let page = store.list(cursor.as_deref(), 100)?;
        all.extend(page.artifacts.into_iter().map(Arc::new));
        match page.next_cursor {
            Some(next) if all.len() < 2000 => cursor = Some(next),
            _ => break,
        }
    }
    all.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.slug.cmp(&b.slug))
    });
    Ok(all)
}

/// Every chunk must belong to the same revision. Decode UTF-8 only once,
/// since a multibyte character can cross the 64 KiB boundary.
fn content(store: &Artifacts, row: &Metadata) -> io::Result<Arc<Document>> {
    let invalid = || io::Error::other("The published snapshot is incomplete. Refresh Artifacts.");
    if row.byte_size > MAX_BYTES as u64 {
        return Err(invalid());
    }
    let mut bytes = Vec::with_capacity(row.byte_size as usize);
    let mut offset = 0;
    loop {
        let chunk = store.read(&row.slug, row.revision, offset, MAX_CHUNK)?;
        let data = base64::engine::general_purpose::STANDARD
            .decode(chunk.data_base64)
            .map_err(io::Error::other)?;
        if chunk.byte_size != row.byte_size
            || chunk.offset != offset
            || data.is_empty()
            || bytes.len() + data.len() > row.byte_size as usize
        {
            return Err(invalid());
        }
        bytes.extend(data);
        match chunk.next_offset {
            Some(next) if next == bytes.len() as u64 => offset = next,
            None if bytes.len() == row.byte_size as usize => break,
            _ => return Err(invalid()),
        }
    }
    let source = String::from_utf8(bytes).map_err(io::Error::other)?;
    Ok(Arc::new(Document::parse(
        source,
        row.content_type == "text/markdown",
    )))
}

fn kind_name(content_type: &str) -> &'static str {
    match content_type {
        "text/html" => "HTML",
        "text/markdown" => "Markdown",
        _ => "Text",
    }
}

impl ArtifactsPage {
    pub(crate) fn owns_escape(&self) -> bool {
        self.open.is_some() || !self.deleting.is_empty()
    }

    pub(crate) fn leave(&mut self) {
        // Do not copy to the clipboard or open a tab on a later visit.
        self.pending = None;
        self.deleting.clear();
        self.look_again();
    }

    /// What a look under way brings can be older than what was just done.
    fn look_again(&mut self) {
        (self.loaded, self.looking) = (None, None);
    }

    /// Looks at the folder and its artifacts off the window's thread: that of a share that is gone
    /// does not answer.
    fn look(&mut self, ctx: &egui::Context, profile: &Path, workspace: &Path) {
        if self.workspace.as_deref() != Some(workspace) {
            *self = Self {
                workspace: Some(workspace.to_owned()),
                ..Self::default()
            };
        }
        let mut wait = Duration::ZERO;
        if self.looking.is_none() && self.loaded.is_none_or(|at| at.elapsed() >= REFRESH) {
            if self.loaded.is_none() {
                wait = glance();
            }
            let known = self.store.clone();
            let (profile, workspace) = (profile.to_owned(), workspace.to_owned());
            self.looking = Some(Job::start(ctx, move || {
                reach::answers(&workspace)?;
                let store = match known {
                    Some(store) if store.directory_is_current(&workspace)? => store,
                    _ => Arc::new(Artifacts::at(&profile, &workspace)?),
                };
                let rows = read_all(&store);
                Ok((store, rows))
            }));
        }
        let Some(result) = self.looking.as_ref().and_then(|job| job.settle(wait)) else {
            return;
        };
        self.looking = None;
        let rows = result.and_then(|(store, rows)| {
            // Another folder is in its place, which has none of all this.
            if !(self.store.as_ref()).is_some_and(|known| Arc::ptr_eq(known, &store)) {
                *self = Self {
                    workspace: self.workspace.take(),
                    store: Some(store),
                    ..Self::default()
                };
            }
            rows
        });
        self.refresh(ctx, rows);
    }

    fn refresh(&mut self, ctx: &egui::Context, rows: io::Result<Vec<Row>>) {
        self.loaded = Some(Instant::now());
        match rows {
            Ok(rows) => {
                let current = |row: &Metadata| {
                    rows.iter()
                        .any(|a| a.slug == row.slug && a.revision == row.revision)
                };
                if self
                    .open
                    .as_ref()
                    .is_some_and(|reader| !current(&reader.row))
                {
                    self.open = None;
                    toast::info(
                        ctx,
                        "The artifact changed. Reopen it to see the latest revision.",
                    );
                }
                if self.pending.as_ref().is_some_and(|p| !current(&p.row)) {
                    self.pending = None;
                    toast::info(ctx, "The artifact changed before it finished loading.");
                }
                self.listed = rows;
                self.unlisted = None;
            }
            // What was read before stays: one failed reading says nothing about it.
            Err(error) => self.unlisted = Some(error.to_string()),
        }
    }

    fn filters(&mut self, ui: &mut Ui) {
        let narrow = ui.available_width() < 660.;
        let search = |ui: &mut Ui, text: &mut String| {
            let field = ui.add(
                egui::TextEdit::singleline(text)
                    .hint_text("Search artifacts")
                    .desired_width(if narrow { f32::INFINITY } else { 198. }),
            );
            crate::find::page_field(&field, text);
        };
        if narrow {
            search(ui, &mut self.search);
        }
        ui.horizontal_wrapped(|ui| {
            if !narrow {
                search(ui, &mut self.search);
            }
            ui.weak("Type");
            for (kind, label) in [
                (None, "Any"),
                (Some("text/html"), "HTML"),
                (Some("text/markdown"), "Markdown"),
            ] {
                ui.selectable_value(&mut self.kind, kind, label);
            }
            controls::row_for(ui, 190.);
            ui.weak("Updated");
            let chooser = egui::ComboBox::from_id_salt("artifact-since")
                .width(106.)
                .selected_text(
                    SINCE
                        .iter()
                        .find(|(days, _)| *days == self.since)
                        .map_or("", |(_, label)| *label),
                )
                .show_ui(ui, |ui| {
                    for (days, label) in SINCE {
                        ui.selectable_value(&mut self.since, days, label);
                    }
                });
            controls::name(&chooser.response, "Time range");
            if (self.kind.is_some() || self.since.is_some() || !self.search.is_empty())
                && ui.small_button("Clear filters").clicked()
            {
                (self.kind, self.since) = (None, None);
                self.search.clear();
            }
        });
    }

    fn collection(&mut self, ui: &mut Ui) -> Option<Action> {
        self.filters(ui);
        let now = crate::sidebar::now_ms();
        let wanted = self.search.trim().to_lowercase();
        let shown: Vec<_> = self
            .listed
            .iter()
            .filter(|row| {
                self.kind.is_none_or(|kind| row.content_type == kind)
                    && self.since.is_none_or(|days| {
                        crate::agent_list::iso_ms(&row.updated_at)
                            .is_some_and(|at| now.saturating_sub(at) <= days * 86_400_000)
                    })
                    && (wanted.is_empty()
                        || title(row).to_lowercase().contains(&wanted)
                        || row.file_name.to_lowercase().contains(&wanted))
            })
            .collect();
        // A filtered-out or newly republished row cannot remain in a batch.
        self.picked.retain(|id, revision| {
            shown
                .iter()
                .any(|row| row.slug == *id && row.revision == *revision)
        });
        if !self.picked.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(format!("{} selected", self.picked.len())).size(12.5));
                if ui.small_button("Delete selected").clicked() {
                    self.deleting = self.picked.clone();
                }
                if ui.small_button("Clear").clicked() {
                    self.picked.clear();
                }
            });
        }
        ui.add_space(8.);
        if shown.is_empty() {
            controls::empty_state(
                ui,
                if self.listed.is_empty() && self.unlisted.is_some() {
                    "The artifacts could not be read."
                } else if self.listed.is_empty() {
                    "No shared artifacts"
                } else {
                    "No artifacts match."
                },
            );
            return None;
        }
        let selected = self.open.as_ref().map(|reader| reader.row.slug.as_str());
        rows::list(ui, &shown, selected, &mut self.picked, now)
    }

    fn body(&mut self, ui: &mut Ui) -> Option<Action> {
        let mut chosen = None;
        let mut close = false;
        let width = ui.available_width();
        let narrow = width < 760.;
        if let Some(reader) = &mut self.open {
            let draw = |ui: &mut Ui| reader.show(ui, false);
            (close, chosen) = if narrow {
                egui::Frame::new().inner_margin(16).show(ui, draw).inner
            } else {
                egui::SidePanel::right("artifact-detail")
                    .width_range(310.0..=width * 0.6)
                    .default_width((width * 0.46).min(620.))
                    .frame(
                        egui::Frame::new()
                            .fill(theme::palette(ui.ctx()).card)
                            .inner_margin(16),
                    )
                    .show_inside(ui, draw)
                    .inner
            };
            if self.deleting.is_empty()
                && !egui::Popup::is_any_open(ui.ctx())
                && !crate::focus::in_field(ui.ctx())
                && ui.memory(|m| m.focused().is_none() && m.top_modal_layer().is_none())
            {
                close |= ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
            }
        }
        let drawer_only = narrow && self.open.is_some();
        if close {
            self.open = None;
            ui.ctx().request_repaint();
        }
        if !drawer_only {
            chosen = egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(16, 10))
                .show(ui, |ui| self.collection(ui))
                .inner
                .or(chosen);
        }
        chosen
    }

    fn deliver(&mut self, ctx: &egui::Context, reader: Reader, to: Destination) -> Option<Reader> {
        self.error = None;
        match to {
            Destination::Drawer => {
                self.open = Some(reader);
                ctx.request_repaint();
            }
            Destination::Clipboard => toast::copy(ctx, reader.document.source.clone(), "artifact"),
            Destination::Browser => {
                self.open = Some(reader.clone());
                return Some(reader);
            }
        }
        None
    }

    fn request(
        &mut self,
        ctx: &egui::Context,
        store: Arc<Artifacts>,
        action: Action,
    ) -> Option<Reader> {
        self.pending = None;
        match action {
            Action::Delete(row) => {
                self.deleting = Revisions::from([(row.slug.clone(), row.revision)])
            }
            Action::Read(row, destination) => {
                if let Some(open) = &self.open
                    && open.row.slug == row.slug
                    && open.row.revision == row.revision
                {
                    return self.deliver(ctx, open.clone(), destination);
                }
                if row.byte_size > u64::from(MAX_CHUNK) {
                    let requested = row.clone();
                    self.pending = Some(Pending {
                        row,
                        destination,
                        job: Job::start(ctx, move || content(&store, &requested)),
                    });
                } else {
                    match content(&store, &row) {
                        Ok(document) => {
                            return self.deliver(
                                ctx,
                                Reader::new(store, row, document),
                                destination,
                            );
                        }
                        Err(e) => self.error = Some(e.to_string()),
                    }
                }
            }
        }
        ctx.request_repaint();
        None
    }

    fn remove(&mut self, ctx: &egui::Context, store: &Artifacts) {
        if self.deleting.is_empty() {
            return;
        }
        self.pending = None;
        let count = self.deleting.len();
        let title = if count == 1 {
            "Delete artifact?"
        } else {
            "Delete artifacts?"
        };
        let body = if count == 1 {
            "Remove this published snapshot and any public link. The original file stays on disk."
                .to_owned()
        } else {
            format!(
                "Remove {count} published snapshots and their public links. The original files stay on disk."
            )
        };
        let mut body = body;
        for (slug, revision) in &self.deleting {
            let name = self
                .listed
                .iter()
                .find(|row| row.slug == *slug && row.revision == *revision)
                .map(|row| crate::chat::hidden::reveal(self::title(row)))
                .unwrap_or_default();
            body.push_str(&format!("\n• {name} ({slug}, revision {revision})"));
        }
        match controls::confirm_always(ctx, DELETE_KEY, title, &body, "Delete") {
            Some(controls::Answer::Confirm { .. }) => {}
            Some(controls::Answer::Cancel) => {
                self.deleting.clear();
                return;
            }
            None => return,
        }
        let mut gone = 0;
        self.error = None;
        for (slug, revision) in std::mem::take(&mut self.deleting) {
            match store.unpublish(&slug, revision) {
                Ok(()) => {
                    gone += 1;
                    self.picked.remove(&slug);
                    if self.open.as_ref().is_some_and(|r| r.row.slug == slug) {
                        self.open = None;
                    }
                }
                Err(error) => {
                    self.error = Some(format!("Deleted {gone} of {count}. {error}"));
                    break;
                }
            }
        }
        self.look_again();
        if gone > 0 {
            toast::info(
                ctx,
                if gone == 1 {
                    "Artifact deleted".into()
                } else {
                    format!("{gone} artifacts deleted")
                },
            );
        }
        ctx.request_repaint();
    }
}

impl Desktop {
    pub(crate) fn artifacts_page(&mut self, ui: &mut Ui, workspace: &Path) {
        let page = &mut self.artifacts;
        page.look(ui.ctx(), self.store.profile_dir(), workspace);
        let p = theme::palette(ui.ctx());
        let mut refresh = false;
        controls::toolbar(ui, p.card, |ui| {
            ui.label(RichText::new("Artifacts").size(14.).color(p.foreground));
            if page.pending.is_some() {
                crate::motion::spinner(ui);
                if ui.small_button("Cancel loading").clicked() {
                    page.pending = None;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                refresh = controls::small_icon_button(ui, Icon::Refresh, "Refresh").clicked();
            });
        });
        if refresh {
            page.error = None;
            page.look_again();
            ui.ctx().request_repaint();
        }
        if let Some(at) = page.loaded.filter(|_| page.looking.is_none()) {
            ui.ctx()
                .request_repaint_after(REFRESH.saturating_sub(at.elapsed()));
        }
        let Some(store) = page.store.clone() else {
            let why = page.unlisted.as_deref();
            controls::empty_state(ui, why.unwrap_or("Loading artifacts…"));
            return;
        };
        for error in page.unlisted.iter().chain(&page.error) {
            ui.colored_label(p.destructive, error);
        }
        let mut open = None;
        if let Some(result) = page.pending.as_ref().and_then(|pending| pending.job.poll()) {
            let pending = page.pending.take().unwrap();
            match result {
                Ok(document) => {
                    open = page.deliver(
                        ui.ctx(),
                        Reader::new(store.clone(), pending.row, document),
                        pending.destination,
                    )
                }
                Err(error) => page.error = Some(error.to_string()),
            }
        }
        if open.is_none()
            && let Some(action) = page.body(ui)
        {
            open = page.request(ui.ctx(), store.clone(), action);
        }
        page.remove(ui.ctx(), &store);
        if let Some(reader) = open {
            self.benches
                .entry(workspace.to_owned())
                .or_default()
                .open_artifact(reader);
            self.page = crate::Page::Workbench;
            ui.ctx().request_repaint();
        }
    }
}

#[cfg(test)]
mod tests;
