//! Read each GitLab tab on first use. The selected list row owns its requests,
//! so leaving the item also drops all its result receivers.

use super::{GitLab, Item, Job, Kind, Page, Resource, controls, string, theme};
use eframe::egui::{self, RichText, Ui};
use serde_json::Value;
use std::{io, path::Path};

mod pipeline;
#[cfg(test)]
mod tests;

#[derive(Default, Clone, Copy, PartialEq, Eq, Hash)]
enum Tab {
    #[default]
    Description,
    Conversation,
    Files,
    Pipeline,
}

#[derive(Default)]
pub(super) struct Details {
    pub(super) index: usize,
    tab: Tab,
    comments: Read<Value>,
    discussion_page: u32,
    files: Read<Vec<File>>,
    pipeline: Read<Value>,
    trace: Option<(u64, Read<String>)>,
}

#[derive(Default)]
struct Read<T> {
    pending: Option<Job<T>>,
    data: Option<T>,
    error: Option<String>,
}

impl<T: Send + 'static> Read<T> {
    /// Keep a successful read visible while refreshing. A failed refresh is
    /// shown alongside that same item's old data and never empties the list.
    fn show(
        &mut self,
        ui: &mut Ui,
        loading: &str,
        refresh: bool,
        start: impl FnOnce() -> Job<T>,
    ) -> Option<&mut T> {
        if let Some(reply) = self.pending.as_ref().and_then(Job::poll) {
            self.pending = None;
            match reply {
                Ok(data) => self.data = Some(data),
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        let retry = if let Some(error) = &self.error {
            ui.colored_label(theme::palette(ui.ctx()).destructive, error);
            controls::ghost_button(ui, true, "Retry").clicked()
        } else {
            false
        };
        if self.pending.is_none()
            && (refresh || retry || self.data.is_none() && self.error.is_none())
        {
            self.error = None;
            self.pending = Some(start());
        }
        if self.pending.is_some() {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(14.0));
                ui.weak(loading);
            });
        }
        self.data.as_mut()
    }
}

struct Selection<'a> {
    path: &'a Path,
    resource: Resource,
    item: &'a Item,
}

impl Selection<'_> {
    /// Resolve the selected account and project on the worker. A numeric IID
    /// alone could point at an unrelated item after an origin change.
    fn load<T: Send + 'static>(
        &self,
        ctx: &egui::Context,
        read: impl FnOnce(&GitLab, &str, Option<&str>) -> io::Result<T> + Send + 'static,
    ) -> Job<T> {
        let path = self.path.to_owned();
        let (resource, iid) = (self.resource, self.item.iid);
        let (url, head) = (self.item.url.clone(), self.item.head.clone());
        Job::start(ctx, move || {
            let api = GitLab::for_worktree(&path)?;
            let url =
                url.ok_or_else(|| io::Error::other("This item has no GitLab project link."))?;
            if Some(api.iid(resource, &url)?) != iid {
                return Err(io::Error::other("GitLab item changed. Refresh the list."));
            }
            read(&api, &url, head.as_deref())
        })
    }
}

impl Details {
    pub(super) fn new(index: usize) -> Self {
        Self {
            index,
            discussion_page: 1,
            ..Default::default()
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        kind: Kind,
        item: &Item,
        markdown: &mut egui_commonmark::CommonMarkCache,
    ) -> Option<String> {
        let selected = kind.resource().map(|resource| Selection {
            path,
            resource,
            item,
        });
        let mut refresh = false;
        if let Some(target) = &selected {
            let tabs = [
                (Tab::Description, "Description"),
                (Tab::Conversation, "Conversation"),
                (Tab::Files, "Files"),
                (Tab::Pipeline, "Pipeline"),
            ];
            let shown = if target.resource == Resource::MergeRequest {
                4
            } else {
                2
            };
            controls::toolbar(ui, theme::palette(ui.ctx()).card, |ui| {
                if let Some(tab) = controls::segmented(ui, self.tab, &tabs[..shown]) {
                    self.tab = tab;
                }
                let loading = match self.tab {
                    Tab::Description => return,
                    Tab::Conversation => self.comments.pending.is_some(),
                    Tab::Files => self.files.pending.is_some(),
                    Tab::Pipeline => self.pipeline.pending.is_some(),
                };
                refresh = super::super::refresh(ui, !loading);
            });
        }
        let mut open = None;
        egui::ScrollArea::vertical()
            .id_salt((
                "gitlab-item",
                item.iid,
                self.index,
                self.tab,
                self.discussion_page,
            ))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                controls::column(ui, 820.0, |ui| {
                    ui.add_space(14.0);
                    ui.weak(&item.reference);
                    ui.heading(&item.title);
                    ui.weak(&item.meta);
                    ui.separator();
                    ui.spacing_mut().item_spacing.y = 7.0;
                    match (self.tab, selected) {
                        (Tab::Conversation, Some(target)) => {
                            self.conversation(ui, target, refresh, &mut open)
                        }
                        (Tab::Files, Some(target)) => self.files(ui, target, refresh),
                        (Tab::Pipeline, Some(target)) => {
                            self.pipeline(ui, target, refresh, &mut open)
                        }
                        _ if item.description.is_empty() => {
                            ui.weak("No description.");
                        }
                        _ => {
                            egui_commonmark::CommonMarkViewer::new().show(
                                ui,
                                markdown,
                                &item.description,
                            );
                        }
                    }
                    ui.add_space(14.0);
                });
            });
        open
    }

    fn conversation(
        &mut self,
        ui: &mut Ui,
        target: Selection<'_>,
        refresh: bool,
        open: &mut Option<String>,
    ) {
        let page = self.discussion_page;
        let ctx = ui.ctx().clone();
        let response = self
            .comments
            .show(ui, "Loading conversation…", refresh, || {
                target.load(&ctx, move |api, url, _| {
                    let data = api.discussions(target.resource, url, Page { page, limit: 30 })?;
                    let threads = data["items"]
                        .as_array()
                        .ok_or_else(|| io::Error::other("Expected GitLab discussions."))?;
                    if threads.iter().any(|thread| !thread["notes"].is_array()) {
                        return Err(io::Error::other("A GitLab discussion has no notes."));
                    }
                    Ok(data)
                })
            });
        let Some(response) = response else {
            return;
        };
        let next = response["nextPage"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n > page);
        let mut goto = None;
        if page > 1 || next.is_some() {
            ui.horizontal(|ui| {
                if controls::ghost_button(ui, page > 1, "Previous").clicked() {
                    goto = Some(page - 1);
                }
                ui.weak(format!("Page {page}"));
                if controls::ghost_button(ui, next.is_some(), "Next").clicked() {
                    goto = next;
                }
            });
        }
        let p = theme::palette(ui.ctx());
        let mut any = false;
        for thread in array(&response["items"]) {
            let mut notes = array(&thread["notes"])
                .iter()
                .filter(|note| note["system"] != true)
                .peekable();
            if notes.peek().is_none() {
                continue;
            }
            any = true;
            controls::card(p.card, p.border)
                .inner_margin(10)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    for (index, note) in notes.enumerate() {
                        if index > 0 {
                            ui.separator();
                        }
                        ui.horizontal_wrapped(|ui| {
                            let user = string(&note["author"]["username"]);
                            ui.strong(if user.is_empty() {
                                "Unknown author".to_owned()
                            } else {
                                format!("@{user}")
                            });
                            ui.small(string(&note["created_at"]).replace('T', " "));
                            if note["resolvable"] == true {
                                ui.weak(if note["resolved"] == true {
                                    "Resolved"
                                } else {
                                    "Unresolved"
                                });
                            }
                            if let Some(id) = note["id"].as_u64()
                                && let Some(url) = &target.item.url
                                && ui.link("Open comment").clicked()
                            {
                                *open = Some(format!("{url}#note_{id}"));
                            }
                        });
                        let pos = &note["position"];
                        let (path, line) =
                            if pos["old_line"].is_number() && !pos["new_line"].is_number() {
                                (string(&pos["old_path"]), &pos["old_line"])
                            } else {
                                (string(&pos["new_path"]), &pos["new_line"])
                            };
                        if !path.is_empty() {
                            let line = line
                                .as_u64()
                                .map(|line| format!(":{line}"))
                                .unwrap_or_default();
                            ui.monospace(format!("{path}{line}"));
                        }
                        // GitLab notes can embed remote images. Show the text without
                        // loading content from any server named in the note.
                        ui.add(
                            egui::Label::new(string(&note["body"]))
                                .wrap()
                                .selectable(true),
                        );
                    }
                });
        }
        if !any {
            ui.weak(if page == 1 && next.is_none() {
                "No comments yet."
            } else {
                "No comments on this page."
            });
        }
        if let Some(page) = goto {
            self.discussion_page = page;
            self.comments = Read::default();
            ui.ctx().request_repaint();
        }
    }

    fn files(&mut self, ui: &mut Ui, target: Selection<'_>, refresh: bool) {
        let ctx = ui.ctx().clone();
        let Some(files) = self.files.show(ui, "Loading files…", refresh, || {
            target.load(&ctx, |api, url, head| files(&api.mr_files(url, head)?))
        }) else {
            return;
        };
        if files.is_empty() {
            ui.weak("No changed files.");
            return;
        }
        let p = theme::palette(ui.ctx());
        for file in files {
            ui.push_id(&file.path, |ui| {
                controls::card(p.card, p.border)
                    .inner_margin(8)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            ui.monospace(&file.path);
                            ui.weak(&file.status);
                            ui.colored_label(p.status_success, format!("+{}", file.added));
                            ui.colored_label(p.destructive, format!("−{}", file.removed));
                        });
                        if let Some(old) = &file.old {
                            ui.small(format!("from {old}"));
                        }
                        if file.lines.is_empty() {
                            ui.weak("Diff content unavailable.");
                        } else {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            let height = ui.fonts(|fonts| fonts.row_height(&theme::mono(11.5)));
                            egui::ScrollArea::both().max_height(320.0).show_rows(
                                ui,
                                height,
                                file.lines.len(),
                                |ui, visible| {
                                    for line in &file.lines[visible] {
                                        let color = if line.starts_with('+') {
                                            p.git_added
                                        } else if line.starts_with('-') {
                                            p.git_deleted
                                        } else if line.starts_with("@@") {
                                            p.link
                                        } else {
                                            p.foreground
                                        };
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(line)
                                                    .font(theme::mono(11.5))
                                                    .color(color),
                                            )
                                            .extend()
                                            .selectable(true),
                                        );
                                    }
                                },
                            );
                        }
                    });
            });
        }
    }
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

struct File {
    path: String,
    old: Option<String>,
    status: String,
    added: u64,
    removed: u64,
    lines: Vec<String>,
}

fn files(data: &Value) -> io::Result<Vec<File>> {
    let missing = || io::Error::other("GitLab returned incomplete file information.");
    data["files"]
        .as_array()
        .ok_or_else(missing)?
        .iter()
        .map(|file| {
            Ok(File {
                path: file["path"].as_str().ok_or_else(missing)?.to_owned(),
                old: file["oldPath"].as_str().map(str::to_owned),
                status: string(&file["status"]).to_owned(),
                added: file["additions"].as_u64().ok_or_else(missing)?,
                removed: file["deletions"].as_u64().ok_or_else(missing)?,
                lines: file["diff"]
                    .as_str()
                    .unwrap_or_default()
                    .lines()
                    .map(str::to_owned)
                    .collect(),
            })
        })
        .collect()
}
