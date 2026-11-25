//! The left sidebar: app header, navigation, projects with their worktree cards, and the toolbar.

use crate::controls::{self, RowFill};
use crate::icons::{self, Icon};
use crate::navigation::Navigation;
use crate::theme::{self, HEADER_HEIGHT, Palette};
use crate::updates::Updates;
use crate::{Desktop, Form};
use eframe::egui::{
    self, Align, Frame, Label, Layout, Margin, Rect, Response, RichText, Sense, Ui, WidgetInfo,
    WidgetType, pos2, vec2,
};
use ruca_workspace::ProjectKind;
use ruca_workspace::workspace_meta::Patch;

struct Card<'a> {
    title: &'a str,
    /// The branch under a custom name, or the directory the checkout lives in.
    detail: Option<&'a str>,
    note: Option<String>,
    main: bool,
    pinned: bool,
    unread: bool,
    /// A terminal session of this window is attached.
    live: bool,
    current: bool,
}

fn worktree_card(ui: &mut Ui, p: &Palette, card: &Card) -> Response {
    let height = 32.0
        + if card.detail.is_some() { 17.0 } else { 0.0 }
        + if card.note.is_some() { 17.0 } else { 0.0 };
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    response.widget_info(|| {
        WidgetInfo::selected(WidgetType::SelectableLabel, true, card.current, card.title)
    });
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let painter = ui.painter();
    if card.current {
        painter.rect(
            rect,
            8,
            p.worktree_sidebar_accent,
            (1.0, p.divider(p.worktree_sidebar_accent)),
            egui::StrokeKind::Inside,
        );
    } else if response.hovered() || response.has_focus() {
        painter.rect_filled(rect, 8, p.hover(p.worktree_sidebar));
    }
    let left = rect.left() + 26.0;
    let mut right = rect.right() - 10.0;
    let mut y = rect.top() + 16.0;

    let dot = pos2(rect.left() + 14.0, y);
    if card.unread {
        painter.circle_filled(dot, 3.5, p.unread);
    } else if card.live {
        painter.circle_filled(dot, 3.5, p.status_success);
    } else {
        painter.circle_stroke(dot, 3.0, (1.2, p.wash(0.35)));
    }
    if card.pinned {
        icons::paint(
            painter,
            Rect::from_center_size(pos2(right - 6.0, y), vec2(12.0, 12.0)),
            Icon::Pin,
            p.muted_foreground,
        );
        right -= 18.0;
    }
    let badge = card.main.then(|| {
        controls::truncated(
            ui,
            "primary",
            theme::sans(10.5),
            p.muted_foreground,
            f32::INFINITY,
        )
    });
    let badge_width = badge.as_ref().map_or(0.0, |b| b.size().x + 18.0);
    let used = controls::text(
        ui,
        pos2(left, y),
        right - left - badge_width,
        card.title,
        theme::sans(13.5),
        p.foreground,
    );
    if let Some(badge) = badge {
        let size = badge.size() + vec2(10.0, 3.0);
        let frame = Rect::from_min_size(pos2(left + used + 8.0, y - size.y / 2.0), size);
        painter.rect_filled(frame, 4, p.wash(0.09));
        painter.galley(
            frame.center() - badge.size() / 2.0,
            badge,
            p.muted_foreground,
        );
    }
    let width = rect.right() - 10.0 - left;
    if let Some(detail) = card.detail {
        y += 18.0;
        controls::text(
            ui,
            pos2(left, y),
            width,
            detail,
            theme::sans(12.0),
            p.muted_foreground,
        );
    }
    if let Some(note) = &card.note {
        y += 17.0;
        controls::text(
            ui,
            pos2(left, y),
            width,
            note,
            theme::sans(12.0),
            p.muted_foreground,
        );
    }
    response
}

impl Desktop {
    pub(crate) fn sidebar(&mut self, ctx: &egui::Context) {
        let p = theme::palette(ctx);
        egui::SidePanel::left("project-navigation")
            .frame(controls::surface(p.worktree_sidebar))
            .default_width(self.saved.sidebar_width.unwrap_or(280.0))
            .width_range(220.0..=500.0)
            .show(ctx, |ui| {
                egui::TopBottomPanel::top("sidebar-header")
                    .frame(Frame::NONE)
                    .exact_height(HEADER_HEIGHT)
                    .show_inside(ui, |ui| self.sidebar_header(ui));
                egui::TopBottomPanel::bottom("sidebar-toolbar")
                    .frame(Frame::NONE)
                    .exact_height(HEADER_HEIGHT)
                    .show_inside(ui, |ui| self.sidebar_toolbar(ui));
                egui::CentralPanel::default()
                    .frame(Frame::NONE)
                    .show_inside(ui, |ui| self.sidebar_body(ui));
            });
    }

    fn sidebar_header(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(6.0);
            if controls::icon_button(ui, Icon::PanelLeft, "Hide projects").clicked() {
                self.sidebar_open = false;
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add_space(14.0);
                ui.add(
                    Label::new(RichText::new("Ruca").size(12.5).color(p.foreground))
                        .selectable(false),
                );
            });
        });
    }

    fn sidebar_toolbar(&mut self, ui: &mut Ui) {
        ui.horizontal_centered(|ui| {
            ui.add_space(8.0);
            let settings = controls::icon_button(ui, Icon::Settings, "Settings");
            egui::Popup::menu(&settings).show(|ui| self.settings_menu(ui));
        });
    }

    fn settings_menu(&mut self, ui: &mut Ui) {
        ui.set_min_width(200.0);
        let selected = self.appearance.as_ref().and_then(|a| a.selected.clone());
        let themes: Vec<(String, String)> = self
            .appearance
            .iter()
            .flat_map(|a| &a.packs)
            .flat_map(|(pack, data)| {
                data.themes
                    .iter()
                    .map(move |(id, theme)| (format!("{pack}/{id}"), theme.title.clone()))
            })
            .collect();
        let mut selection = None;
        ui.menu_button("Theme", |ui| {
            if ui
                .selectable_label(selected.is_none(), "System default")
                .clicked()
            {
                selection = Some(None);
            }
            for (key, title) in &themes {
                if ui
                    .selectable_label(selected.as_ref() == Some(key), title)
                    .clicked()
                {
                    selection = Some(Some(key.clone()));
                }
            }
        });
        if let Some(choice) = selection {
            match self.store.select_theme(choice.as_deref()) {
                Ok(data) => {
                    theme::apply(ui.ctx(), data.selected_theme());
                    self.appearance = Some(data);
                }
                Err(e) => self.error = Some(e.to_string()),
            }
            ui.close();
        }
        if ui.button("Install theme pack…").clicked() {
            if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                match self.store.install_theme_pack(&dir) {
                    // Cleared so the next frame reads the catalog with the new pack.
                    Ok(_) => self.appearance = None,
                    Err(e) => self.error = Some(e.to_string()),
                }
            }
            ui.close();
        }
        if Updates::configured() {
            ui.separator();
            if ui.button("Software updates…").clicked() {
                self.updates.open(ui.ctx());
                ui.close();
            }
        }
    }

    fn sidebar_body(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        let fill = RowFill {
            hover: p.hover(p.worktree_sidebar),
            current: p.worktree_sidebar_accent,
        };
        ui.spacing_mut().item_spacing.y = 0.0;

        Frame::new()
            .inner_margin(Margin {
                left: 8,
                right: 8,
                top: 8,
                bottom: 4,
            })
            .show(ui, |ui| {
                let (rect, response) = controls::row(ui, 30.0, false, true, fill, "Remote runtime");
                let middle = rect.center().y;
                icons::paint(
                    ui.painter(),
                    Rect::from_center_size(pos2(rect.left() + 16.0, middle), vec2(16.0, 16.0)),
                    Icon::Server,
                    p.muted_foreground,
                );
                controls::text(
                    ui,
                    pos2(rect.left() + 32.0, middle),
                    rect.width() - 40.0,
                    "Remote runtime",
                    theme::sans(13.0),
                    p.foreground,
                );
                if response.clicked() {
                    self.remote.open(&self.store);
                }
            });

        ui.add_space(8.0);
        let can_branch = self.is_git() && self.creation.is_none();
        controls::strip(ui, 32.0, 8.0, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let new_worktree = ui
                    .add_enabled_ui(can_branch, |ui| {
                        controls::icon_button(ui, Icon::Plus, "New worktree")
                    })
                    .inner;
                if new_worktree.clicked() {
                    self.error = None;
                    self.form = Some(Form::Worktree {
                        branch: String::new(),
                        path: String::new(),
                        agent: None,
                    });
                }
                if controls::icon_button(ui, Icon::FolderPlus, "Add project").clicked() {
                    self.open_project_form();
                }
                if controls::icon_button(ui, Icon::Refresh, "Refresh projects").clicked() {
                    self.next = Some(Navigation::Refresh);
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add_space(8.0);
                    ui.add(
                        Label::new(
                            RichText::new("Projects")
                                .size(12.0)
                                .color(p.muted_foreground),
                        )
                        .selectable(false),
                    );
                });
            });
        });

        egui::ScrollArea::vertical()
            .id_salt("workspace-list")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin {
                        left: 8,
                        right: 8,
                        top: 2,
                        bottom: 8,
                    })
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        self.project_list(ui, &p, fill);
                    });
            });
    }

    pub(crate) fn open_project_form(&mut self) {
        self.error = None;
        self.form = Some(Form::Project {
            path: String::new(),
        });
    }

    fn project_list(&mut self, ui: &mut Ui, p: &Palette, fill: RowFill) {
        if self.projects.is_empty() {
            controls::empty_state(ui, "No projects yet.");
            ui.add_space(10.0);
            ui.vertical_centered(|ui| {
                if controls::primary_button(ui, true, "Add project").clicked() {
                    self.open_project_form();
                }
            });
            return;
        }
        let mut open_project = None;
        let mut open_workspace = None;
        let mut archive_change = None;
        let mut meta_change = None;
        for project in &self.projects {
            let current = self.project.as_ref() == Some(project);
            let (rect, response) = controls::row(ui, 30.0, false, true, fill, &project.name);
            let middle = rect.center().y;
            // The fold arrow leads the title, so every arrow sits in one column.
            icons::paint(
                ui.painter(),
                Rect::from_center_size(pos2(rect.left() + 12.0, middle), vec2(12.0, 12.0)),
                if current {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                p.muted_foreground,
            );
            icons::paint(
                ui.painter(),
                Rect::from_center_size(pos2(rect.left() + 31.0, middle), vec2(14.0, 14.0)),
                if project.kind == ProjectKind::Git {
                    Icon::GitBranch
                } else {
                    Icon::Folder
                },
                p.muted_foreground,
            );
            controls::text(
                ui,
                pos2(rect.left() + 46.0, middle),
                rect.width() - 54.0,
                &project.name,
                theme::sans(13.5),
                if current {
                    p.foreground
                } else {
                    theme::mix(p.foreground, 0.8, p.worktree_sidebar)
                },
            );
            if response
                .on_hover_text(project.path.display().to_string())
                .clicked()
                && !current
            {
                open_project = Some(project.clone());
            }
            if !current {
                continue;
            }

            for w in &self.workspaces {
                let meta = self.metadata.get(&w.path);
                let directory = w.path.file_name().and_then(|n| n.to_str());
                let custom = meta.and_then(|m| m.name.as_deref());
                let title = custom
                    .or(w.branch.as_deref())
                    .or(directory)
                    .unwrap_or("Workspace");
                let detail = match (custom, w.branch.as_deref()) {
                    (Some(_), Some(branch)) => Some(branch),
                    _ => directory.filter(|d| *d != title),
                };
                let note = meta.and_then(|m| {
                    let comment = m.comment.lines().next().unwrap_or_default().trim();
                    match (m.status.as_deref(), comment.is_empty()) {
                        (Some(status), true) => Some(status.to_owned()),
                        (Some(status), false) => Some(format!("{status} · {comment}")),
                        (None, false) => Some(comment.to_owned()),
                        (None, true) => None,
                    }
                });
                let selected = self.workspace.as_ref() == Some(&w.path);
                let card = worktree_card(
                    ui,
                    p,
                    &Card {
                        title,
                        detail,
                        note,
                        main: w.is_main && project.kind == ProjectKind::Git,
                        pinned: meta.is_some_and(|m| m.pinned),
                        unread: meta.is_some_and(|m| m.unread),
                        live: self.has_sessions(&w.path),
                        current: selected,
                    },
                )
                .on_hover_ui(|ui| {
                    ui.label(w.path.display().to_string());
                    if let Some(m) = meta {
                        if m.pinned {
                            ui.label("Pinned");
                        }
                        if let Some(status) = &m.status {
                            ui.label(status);
                        }
                        if !m.comment.is_empty() {
                            ui.label(&m.comment);
                        }
                    }
                });
                // Reopening the current workspace would drop its open editor tabs.
                if card.clicked() && !selected {
                    open_workspace = Some(w.path.clone());
                }
                let (pinned, unread) = meta.map_or((false, false), |m| (m.pinned, m.unread));
                card.context_menu(|ui| {
                    if ui.button(if pinned { "Unpin" } else { "Pin" }).clicked() {
                        meta_change = Some((
                            w.clone(),
                            Patch {
                                pinned: Some(!pinned),
                                ..Default::default()
                            },
                        ));
                        ui.close();
                    }
                    let label = if unread {
                        "Mark as read"
                    } else {
                        "Mark as unread"
                    };
                    if ui.button(label).clicked() {
                        meta_change = Some((
                            w.clone(),
                            Patch {
                                unread: Some(!unread),
                                ..Default::default()
                            },
                        ));
                        ui.close();
                    }
                    if !w.is_main || project.kind == ProjectKind::Folder {
                        ui.separator();
                        if ui.button("Archive worktree").clicked() {
                            archive_change = Some((w.path.clone(), true));
                            ui.close();
                        }
                    }
                });
            }
            if self
                .creation
                .as_ref()
                .is_some_and(|c| &c.project == project)
            {
                controls::strip(ui, 28.0, 0.0, |ui| {
                    ui.add_space(8.0);
                    ui.add(egui::Spinner::new().size(12.0));
                    ui.add(
                        Label::new(RichText::new("Creating worktree…").size(12.0).weak())
                            .selectable(false),
                    );
                });
            }
            if !self.archived.is_empty() {
                let label = format!("Archived, {} worktrees", self.archived.len());
                let (rect, response) = controls::row(ui, 28.0, false, true, fill, &label);
                let middle = rect.center().y;
                let used = controls::text(
                    ui,
                    pos2(rect.left() + 26.0, middle),
                    rect.width() - 34.0,
                    "Archived",
                    theme::sans(12.0),
                    p.muted_foreground,
                );
                controls::text(
                    ui,
                    pos2(rect.left() + 34.0 + used, middle),
                    rect.width() - 42.0 - used,
                    &self.archived.len().to_string(),
                    theme::sans(11.0),
                    p.muted_foreground,
                );
                egui::Popup::menu(&response).show(|ui| {
                    ui.add(
                        Label::new(RichText::new("Restore archived worktree").size(12.0).weak())
                            .selectable(false),
                    );
                    for w in &self.archived {
                        if ui.button(w.path.display().to_string()).clicked() {
                            archive_change = Some((w.path.clone(), false));
                            ui.close();
                        }
                    }
                });
            }
        }
        if let Some((workspace, patch)) = meta_change
            && let Some(project) = &self.project
        {
            // Only the card changes; a full refresh would reopen the workspace and its tabs.
            let saved = self
                .store
                .workspace_metadata(project, &workspace, patch)
                .and_then(|_| self.store.project_metadata(project));
            match saved {
                Ok(entries) => self.metadata = entries,
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        if let Some((target, archived)) = archive_change
            && let Some(project) = &self.project
        {
            match self.store.set_archived(project, &target, archived) {
                Ok(_) => self.next = Some(Navigation::Refresh),
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        if let Some(project) = open_project {
            self.next = Some(Navigation::Project(project));
        }
        if let Some(path) = open_workspace {
            self.next = Some(Navigation::Workspace(path));
        }
    }
}
