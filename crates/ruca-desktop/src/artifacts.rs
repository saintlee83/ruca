//! Orca's Artifacts page: the HTML and Markdown documents agents published from the open
//! workspace, kept by the local artifacts store.

use crate::Desktop;
use crate::controls;
use crate::theme;
use base64::Engine;
use eframe::egui::{self, RichText, Ui};
use ruca_artifacts::{Artifacts, Metadata};
use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Orca's Updated filter: any time, or within so many days.
const SINCE: [(Option<u64>, &str); 4] = [
    (None, "Any time"),
    (Some(1), "Today"),
    (Some(7), "Past 7 days"),
    (Some(30), "Past 30 days"),
];

/// The page's state.
#[derive(Default)]
pub(crate) struct ArtifactsPage {
    listed: Option<(Instant, PathBuf, Vec<Metadata>)>,
    error: Option<String>,
    search: String,
    /// Orca's Type filter: none, or `text/html` or `text/markdown`.
    kind: Option<&'static str>,
    since: Option<u64>,
    /// The artifacts picked for a bulk delete, and the one open in the drawer with its text.
    picked: BTreeSet<String>,
    open: Option<(String, String)>,
    /// The artifacts waiting for Delete to be confirmed.
    deleting: Vec<String>,
    markdown: egui_commonmark::CommonMarkCache,
}

/// Every artifact of the workspace, page by page.
fn read_all(store: &Artifacts) -> io::Result<Vec<Metadata>> {
    let mut all = vec![];
    let mut cursor = None;
    loop {
        let page = store.list(cursor.as_deref(), 100)?;
        all.extend(page.artifacts);
        match page.next_cursor {
            Some(next) if all.len() < 2000 => cursor = Some(next),
            _ => break,
        }
    }
    all.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    Ok(all)
}

/// An artifact's text.
fn content(store: &Artifacts, artifact: &Metadata) -> io::Result<String> {
    let mut bytes = vec![];
    let mut offset = 0;
    loop {
        // The store gives at most 64 KiB at a time.
        let chunk = store.read(&artifact.slug, artifact.revision, offset, 64 * 1024)?;
        let data = base64::engine::general_purpose::STANDARD
            .decode(chunk.data_base64)
            .map_err(io::Error::other)?;
        bytes.extend(data);
        match chunk.next_offset {
            Some(next) => offset = next,
            None => break,
        }
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn kind_name(content_type: &str) -> &'static str {
    if content_type == "text/html" {
        "HTML"
    } else {
        "Markdown"
    }
}

fn size(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / f64::from(1 << 20)),
        b if b >= 1 << 10 => format!("{:.1} KB", b as f64 / 1024.0),
        b => format!("{b} B"),
    }
}

impl Desktop {
    pub(crate) fn artifacts_page(&mut self, ui: &mut Ui, workspace: &Path) {
        let p = theme::palette(ui.ctx());
        let profile = self.store.profile_dir().to_owned();
        let skip_confirm = self
            .settings
            .skipped_confirmations
            .iter()
            .any(|k| k == DELETE_KEY);
        let page = &mut self.artifacts;
        let store = match Artifacts::at(&profile, workspace) {
            Ok(store) => store,
            Err(e) => {
                controls::empty_state(ui, &e.to_string());
                return;
            }
        };
        let mut refresh = false;
        controls::toolbar(ui, p.card, |ui| {
            ui.label(RichText::new("Artifacts").size(14.0).color(p.foreground));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                refresh = controls::small_icon_button(ui, crate::icons::Icon::Refresh, "Refresh")
                    .clicked();
            });
        });
        let stale = page.listed.as_ref().is_none_or(|(at, place, _)| {
            at.elapsed() >= Duration::from_secs(10) || place != workspace
        });
        if refresh || stale {
            match read_all(&store) {
                Ok(list) => page.listed = Some((Instant::now(), workspace.to_owned(), list)),
                Err(e) => page.error = Some(e.to_string()),
            }
        }
        if let Some(error) = &page.error {
            ui.colored_label(p.destructive, error);
        }
        let list = page.listed.as_ref().map_or(&[][..], |(.., l)| &l[..]);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let wanted = page.search.trim().to_lowercase();
        let shown: Vec<&Metadata> = list
            .iter()
            .filter(|a| page.kind.is_none_or(|k| a.content_type == k))
            .filter(|a| {
                page.since.is_none_or(|days| {
                    crate::agent_list::iso_ms(&a.updated_at)
                        .is_some_and(|at| now.saturating_sub(at) <= days * 86_400_000)
                })
            })
            .filter(|a| {
                wanted.is_empty()
                    || a.title
                        .as_deref()
                        .unwrap_or(&a.file_name)
                        .to_lowercase()
                        .contains(&wanted)
                    || a.file_name.to_lowercase().contains(&wanted)
            })
            .collect();
        let mut open = None;
        let mut delete_picked = false;
        // Orca's detail drawer.
        if let Some((slug, text)) = &page.open
            && let Some(artifact) = list.iter().find(|a| &a.slug == slug)
        {
            let mut close = false;
            egui::SidePanel::right("artifact-detail")
                .default_width(420.0)
                .frame(egui::Frame::new().fill(p.card).inner_margin(16))
                .show_inside(ui, |ui| {
                    ui.horizontal(|ui| {
                        let title = artifact.title.as_deref().unwrap_or(&artifact.file_name);
                        ui.label(RichText::new(title).size(15.0).strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            close =
                                controls::small_icon_button(ui, crate::icons::Icon::Close, "Close")
                                    .clicked();
                        });
                    });
                    ui.label(
                        RichText::new(format!(
                            "{} · {} · {} · revision {}",
                            artifact.file_name,
                            kind_name(&artifact.content_type),
                            size(artifact.byte_size),
                            artifact.revision
                        ))
                        .size(12.0)
                        .color(p.muted_foreground),
                    );
                    ui.horizontal(|ui| {
                        if ui.small_button("Copy").clicked() {
                            crate::toast::copy(ui.ctx(), text.clone(), "artifact");
                        }
                        if ui.small_button("Delete artifact").clicked() {
                            page.deleting = vec![artifact.slug.clone()];
                        }
                    });
                    ui.separator();
                    egui::ScrollArea::vertical()
                        .id_salt("artifact-preview")
                        .show(ui, |ui| {
                            if artifact.content_type == "text/markdown" {
                                egui_commonmark::CommonMarkViewer::new().show(
                                    ui,
                                    &mut page.markdown,
                                    text,
                                );
                            } else {
                                // HTML shows as its source: the page itself is not drawn here.
                                ui.label(RichText::new(text).monospace().size(11.5));
                            }
                        });
                });
            if close {
                page.open = None;
            }
        }
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(24, 12))
            .show(ui, |ui| {
                // Orca's search and filters.
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut page.search)
                            .hint_text("Search artifacts")
                            .desired_width(220.0),
                    );
                    ui.label(RichText::new("Type").size(12.0).color(p.muted_foreground));
                    for (kind, label) in [
                        (None, "Any"),
                        (Some("text/html"), "HTML"),
                        (Some("text/markdown"), "Markdown"),
                    ] {
                        if ui.selectable_label(page.kind == kind, label).clicked() {
                            page.kind = kind;
                        }
                    }
                    ui.label(
                        RichText::new("Updated")
                            .size(12.0)
                            .color(p.muted_foreground),
                    );
                    egui::ComboBox::from_id_salt("artifact-since")
                        .selected_text(
                            SINCE
                                .iter()
                                .find(|(d, _)| *d == page.since)
                                .map_or("", |(_, l)| l),
                        )
                        .show_ui(ui, |ui| {
                            for (days, label) in SINCE {
                                ui.selectable_value(&mut page.since, days, label);
                            }
                        });
                    let filtering =
                        page.kind.is_some() || page.since.is_some() || !wanted.is_empty();
                    if filtering && ui.small_button("Clear filters").clicked() {
                        (page.kind, page.since) = (None, None);
                        page.search.clear();
                    }
                });
                // Orca's bulk bar.
                if !page.picked.is_empty() {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("{} selected", page.picked.len())).size(12.5),
                        );
                        if ui.small_button("Delete").clicked() {
                            delete_picked = true;
                        }
                        if ui.small_button("Clear").clicked() {
                            page.picked.clear();
                        }
                    });
                }
                ui.add_space(8.0);
                if shown.is_empty() {
                    let said = if list.is_empty() {
                        "No shared artifacts"
                    } else {
                        "No artifacts match."
                    };
                    controls::empty_state(ui, said);
                    return;
                }
                egui::ScrollArea::vertical()
                    .id_salt("artifacts")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        egui::Grid::new("artifact-table")
                            .num_columns(5)
                            .spacing([20.0, 8.0])
                            .striped(true)
                            .show(ui, |ui| {
                                ui.label("");
                                for label in ["Title", "Type", "Updated", "Size"] {
                                    ui.label(
                                        RichText::new(label).size(12.0).color(p.muted_foreground),
                                    );
                                }
                                ui.end_row();
                                for artifact in shown {
                                    let mut on = page.picked.contains(&artifact.slug);
                                    if ui.checkbox(&mut on, "").changed() {
                                        if on {
                                            page.picked.insert(artifact.slug.clone());
                                        } else {
                                            page.picked.remove(&artifact.slug);
                                        }
                                    }
                                    let title =
                                        artifact.title.as_deref().unwrap_or(&artifact.file_name);
                                    if ui.link(title).on_hover_text(&artifact.file_name).clicked() {
                                        open = Some(artifact.slug.clone());
                                    }
                                    ui.label(
                                        RichText::new(kind_name(&artifact.content_type)).size(12.5),
                                    );
                                    let updated = crate::agent_list::iso_ms(&artifact.updated_at)
                                        .map_or_else(
                                            || artifact.updated_at.clone(),
                                            |at| crate::chat::ago(at, now),
                                        );
                                    ui.label(
                                        RichText::new(updated).size(12.5).color(p.muted_foreground),
                                    );
                                    ui.label(
                                        RichText::new(size(artifact.byte_size))
                                            .size(12.5)
                                            .color(p.muted_foreground),
                                    );
                                    ui.end_row();
                                }
                            });
                    });
            });
        if let Some(slug) = open
            && let Some(artifact) = list.iter().find(|a| a.slug == slug)
        {
            match content(&store, artifact) {
                Ok(text) => page.open = Some((slug, text)),
                Err(e) => page.error = Some(e.to_string()),
            }
        }
        if delete_picked {
            page.deleting = page.picked.iter().cloned().collect();
        }
        // Orca asks before artifacts go, unless told not to.
        let mut confirmed = false;
        if !page.deleting.is_empty() {
            if skip_confirm {
                confirmed = true;
            } else {
                let count = page.deleting.len();
                let (title, body) = if count == 1 {
                    (
                        "Delete artifact?",
                        "It is removed from this workspace's artifacts.".to_owned(),
                    )
                } else {
                    (
                        "Delete artifacts?",
                        format!("{count} artifacts are removed from this workspace's artifacts."),
                    )
                };
                match controls::confirm(ui.ctx(), DELETE_KEY, title, &body, "Delete") {
                    Some(controls::Answer::Confirm { remember }) => {
                        if remember {
                            self.settings
                                .skipped_confirmations
                                .push(DELETE_KEY.to_owned());
                        }
                        confirmed = true;
                    }
                    Some(controls::Answer::Cancel) => page.deleting.clear(),
                    None => {}
                }
            }
        }
        if confirmed {
            let page = &mut self.artifacts;
            let mut gone = 0;
            for slug in std::mem::take(&mut page.deleting) {
                let revision = list_revision(page, &slug);
                match revision.map(|r| store.unpublish(&slug, r)) {
                    Some(Ok(())) => gone += 1,
                    Some(Err(e)) => page.error = Some(e.to_string()),
                    None => {}
                }
                page.picked.remove(&slug);
                if page.open.as_ref().is_some_and(|(s, _)| *s == slug) {
                    page.open = None;
                }
            }
            page.listed = None;
            if gone > 1 {
                crate::toast::info(ui.ctx(), format!("{gone} artifacts deleted"));
            }
        }
    }
}

/// The revision an artifact was listed at, which its deletion must name.
fn list_revision(page: &ArtifactsPage, slug: &str) -> Option<u64> {
    let (.., list) = page.listed.as_ref()?;
    list.iter().find(|a| a.slug == slug).map(|a| a.revision)
}

/// The confirmation a Don't ask again skips, as kept in the settings.
const DELETE_KEY: &str = "delete-artifact";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_artifact_s_size_reads_in_its_unit() {
        assert_eq!(size(512), "512 B");
        assert_eq!(size(2048), "2.0 KB");
        assert_eq!(size(3 << 20), "3.0 MB");
    }
}
