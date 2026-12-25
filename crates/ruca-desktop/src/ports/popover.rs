//! Workspace port counts use the Ports panel's last local snapshot. Hover
//! and opening the popover request a refresh through that same reader.
use super::{Desktop, Icon, Listener, Path, PathBuf, Ports, Ui, controls, egui, theme};
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

struct Group<'a> {
    root: &'a Path,
    rows: Vec<&'a Listener>,
}

struct List<'a> {
    groups: Vec<Group<'a>>,
    external: Vec<&'a Listener>,
    count: usize,
}

pub(super) fn owner<'a>(dir: &Path, roots: impl Iterator<Item = &'a Path>) -> Option<&'a Path> {
    roots
        .filter(|path| dir.starts_with(path))
        .max_by_key(|path| path.components().count())
}

impl<'a> List<'a> {
    fn new(rows: &'a [Listener], current: &'a Path, others: &'a [PathBuf]) -> Self {
        let mut members = BTreeMap::<&Path, Vec<&Listener>>::new();
        let mut external = Vec::new();
        for row in rows {
            let roots = std::iter::once(current).chain(others.iter().map(PathBuf::as_path));
            if let Some(path) = owner(&row.cwd, roots) {
                members.entry(path).or_default().push(row);
            } else {
                external.push(row);
            }
        }
        let mut groups: Vec<_> = members
            .into_iter()
            .map(|(root, rows)| Group { root, rows })
            .collect();
        groups.sort_by_key(|g| g.root != current);
        let count = rows.len() - external.len();
        Self {
            groups,
            external,
            count,
        }
    }
}

enum Action {
    Browser(u16),
    Panel,
    Details(Listener),
}

impl Desktop {
    pub(crate) fn ports_segment(&mut self, ui: &mut Ui) -> bool {
        self.settle_stop();
        let Some(workspace) = self.workspace.as_deref() else {
            return false;
        };
        self.ports.select_root(workspace);
        // Reap finished work even if the popover closed in the meantime.
        self.ports.refresh(ui.ctx(), &self.store, false, false);
        let others: Vec<_> = self
            .workspaces
            .iter()
            .map(|w| w.path.clone())
            .chain(
                self.projects
                    .iter()
                    .filter(|p| self.project.as_ref() != Some(*p))
                    .filter_map(|p| self.listings.get(&p.path))
                    .flat_map(|l| l.workspaces.iter().map(|w| w.path.clone())),
            )
            .filter(|path| path != workspace)
            .collect();
        let list = List::new(&self.ports.listed, workspace, &others);
        let p = theme::palette(ui.ctx());
        let segment = ui
            .add(
                egui::Label::new(
                    egui::RichText::new(format!("Ports {}", list.count))
                        .size(12.)
                        .color(p.muted_foreground),
                )
                .selectable(false)
                .sense(egui::Sense::click()),
            )
            .on_hover_text(format!(
                "{} workspace ports · {} external",
                list.count,
                list.external.len()
            ));
        controls::name_button(&segment, &format!("Ports {}", list.count), "");
        let mut refresh = false;
        let mut action = None;
        let shown = egui::Popup::menu(&segment)
            .id(ui.id().with("ports-popover"))
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(384.0_f32.min((ui.ctx().screen_rect().width() - 32.).max(160.)));
                ui.horizontal(|ui| {
                    ui.strong("Ports");
                    ui.weak(format!(
                        "{} workspace · {} external",
                        list.count,
                        list.external.len()
                    ));
                    if controls::small_icon_button(ui, Icon::Refresh, "Refresh port list").clicked()
                    {
                        refresh = true;
                    }
                });
                ui.separator();
                if let Some(error) = &self.ports.error {
                    ui.colored_label(p.destructive, "Port list unavailable")
                        .on_hover_text(error);
                }
                if self.ports.job.is_some() || self.ports.read.is_none() {
                    ui.weak("Refreshing ports…");
                } else if list.groups.is_empty() && self.ports.error.is_none() {
                    ui.weak("No workspace ports detected");
                }
                egui::ScrollArea::vertical()
                    .id_salt("workspace-ports")
                    .max_height((ui.ctx().screen_rect().height() * 0.50).clamp(90., 400.))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for group in &list.groups {
                            ui.push_id(group.root, |ui| {
                                let label = group
                                    .root
                                    .file_name()
                                    .unwrap_or(group.root.as_os_str())
                                    .to_string_lossy();
                                ui.horizontal(|ui| {
                                    ui.strong(label)
                                        .on_hover_text(group.root.display().to_string());
                                    ui.weak(group.rows.len().to_string());
                                    if group.root == workspace {
                                        ui.weak("Current");
                                    }
                                });
                                for row in &group.rows {
                                    self.ports.port_row(ui, row, &mut action);
                                }
                            });
                        }
                        if !list.external.is_empty() {
                            egui::CollapsingHeader::new(format!(
                                "External ({})",
                                list.external.len()
                            ))
                            .id_salt("ports-external")
                            .default_open(false)
                            .show(ui, |ui| {
                                for row in &list.external {
                                    self.ports.port_row(ui, row, &mut action);
                                }
                            });
                        }
                    });
                ui.separator();
                if ui.button("Open Ports panel").clicked() {
                    action = Some(Action::Panel);
                }
                if action.is_some() {
                    ui.close();
                }
            })
            .is_some();
        self.ports.refresh(
            ui.ctx(),
            &self.store,
            refresh,
            shown || segment.hovered() || segment.has_focus(),
        );
        match action {
            Some(Action::Browser(port)) => {
                self.open_port(format!("http://localhost:{port}"), ui.ctx());
            }
            Some(Action::Details(listener)) => {
                self.ports.details = Some(listener);
                return true;
            }
            Some(Action::Panel) => return true,
            None => {}
        }
        false
    }

    /// Opens a listener's address where the user has links open.
    pub(super) fn open_port(&mut self, url: String, ctx: &egui::Context) {
        if self.settings.links_in_ruca == Some(false) {
            ctx.open_url(egui::OpenUrl::new_tab(url));
        } else if let Err(err) = self.browser.open(&url, ctx) {
            self.error = Some(err.to_string());
        } else {
            // Only the embedded browser needs the selected page to
            // return to its tab. Other platforms use a new window.
            #[cfg(target_os = "macos")]
            {
                self.page = crate::Page::Workbench;
            }
        }
    }
}

impl Ports {
    fn port_row(&self, ui: &mut Ui, listener: &Listener, action: &mut Option<Action>) {
        let port = listener.port;
        let url = format!("http://localhost:{port}");
        let name = self
            .names
            .get(&listener.pid)
            .map_or("Unknown process", String::as_str);
        // Reordering or refreshing between press and release cannot dispatch
        // the click to a different listener at the same screen position.
        ui.push_id(
            (listener.pid, port, &listener.address, &listener.cwd),
            |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .button(format!(":{port}"))
                        .on_hover_text(format!("Open {url} in browser"))
                        .clicked()
                    {
                        *action = Some(Action::Browser(port));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if controls::small_icon_button(
                            ui,
                            Icon::Ellipsis,
                            &format!("Show details for port {port}"),
                        )
                        .clicked()
                        {
                            *action = Some(Action::Details(listener.clone()));
                        }
                        if controls::small_icon_button(
                            ui,
                            Icon::Copy,
                            &format!("Copy address for port {port}"),
                        )
                        .clicked()
                        {
                            crate::toast::copy(ui.ctx(), url, "address");
                        }
                        ui.add(
                            egui::Label::new(format!("{name} · {}", listener.address)).truncate(),
                        )
                        .on_hover_text(listener.cwd.display().to_string());
                    });
                });
            },
        );
    }
}
