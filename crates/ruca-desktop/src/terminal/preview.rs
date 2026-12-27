//! Reuse the pane's parser for a read-only preview. Never attach another
//! client, resize the PTY, replay control sequences or acknowledge activity.
use super::{Marks, Screen, Terminal, paint_grid, pictures, terminal_colors, theme};
use crate::{Desktop, Navigation, Page, controls};
use eframe::egui::{self, Context, Id, RichText, Ui, Vec2, vec2};
use ruca_sessions::Uuid;
use ruca_terminal::Pictures;
use std::path::{Path, PathBuf};

#[cfg(test)]
mod tests;

#[derive(Clone)]
struct Target {
    path: PathBuf,
    pane: Uuid,
}

fn id() -> Id {
    Id::new("live-terminal-preview")
}

pub(crate) fn open(ctx: &Context, path: &Path, pane: Uuid) {
    ctx.data_mut(|d| {
        d.insert_temp(
            id(),
            Target {
                path: path.to_owned(),
                pane,
            },
        )
    });
    ctx.request_repaint();
}

#[derive(Clone, Copy)]
pub(super) struct Crop {
    pub top: u16,
    pub left: u16,
    pub rows: u16,
    pub cols: u16,
}

impl Crop {
    // Keep the cursor visible when a large terminal exceeds the preview.
    fn new(screen: &Screen, available: Vec2, cell: Vec2) -> Self {
        let (height, width) = screen.size();
        let (row, col) = screen.cursor_position();
        let rows = ((available.y / cell.y) as u16)
            .clamp(1, 60)
            .min(height.get());
        let cols = ((available.x / cell.x) as u16)
            .clamp(1, 160)
            .min(width.get());
        Self {
            top: row
                .saturating_add(1)
                .saturating_sub(rows)
                .min(height.get() - rows),
            left: col
                .saturating_add(1)
                .saturating_sub(cols)
                .min(width.get() - cols),
            rows,
            cols,
        }
    }
}

fn grid(
    ui: &mut Ui,
    screen: &Screen,
    held: &Pictures,
    shown: &mut pictures::Shown,
    available: Vec2,
) {
    let mut font = theme::terminal_font(ui.ctx());
    let (rows, cols) = screen.size();
    let measure =
        |font: &egui::FontId| ui.fonts(|f| vec2(f.glyph_width(font, 'M'), f.row_height(font)));
    let normal = measure(&font);
    let fit = (available.x / normal.x / f32::from(cols.get()))
        .min(available.y / normal.y / f32::from(rows.get()));
    font.size = (font.size * fit).clamp(9., 15.);
    let cell = measure(&font);
    let area = Crop::new(screen, available, cell);
    let size = vec2(f32::from(area.cols), f32::from(area.rows)) * cell;
    let (_, rect) = ui.allocate_space(size.min(available));
    let colors = terminal_colors(ui);
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0, colors.background);
    let at = (rect.min, cell);
    let pictures = shown.layer(ui.ctx(), (screen, held), Some(area), at, &colors.ansi);
    paint_grid(
        &painter,
        at,
        &font,
        (screen, Some(area)),
        &Marks {
            selection: None,
            find: None,
            active: None,
        },
        &colors,
        &pictures,
    );
    if area.rows < rows.get() || area.cols < cols.get() {
        ui.weak(format!(
            "Showing {} × {} of {} × {} cells near the cursor",
            area.cols, area.rows, cols, rows
        ));
    }
}

impl Desktop {
    fn preview_panes(&self, path: &Path) -> impl Iterator<Item = &Terminal> {
        self.benches
            .get(path)
            .into_iter()
            .flat_map(|tabs| tabs.terminals())
            .flat_map(|split| split.leaves())
    }

    pub(crate) fn preview_menu(&self, ui: &mut Ui, path: &Path) {
        let panes: Vec<_> = self.preview_panes(path).filter(|t| !t.ended).collect();
        match panes.as_slice() {
            [] => return,
            [pane] => {
                if ui.button("Preview terminal").clicked() {
                    open(ui.ctx(), path, pane.id());
                    ui.close();
                }
            }
            _ => {
                ui.menu_button("Preview terminal", |ui| {
                    for (at, pane) in panes.iter().enumerate() {
                        if ui
                            .push_id(pane.id(), |ui| {
                                ui.button(format!("{} · {}", at + 1, pane.label()))
                            })
                            .inner
                            .clicked()
                        {
                            open(ui.ctx(), path, pane.id());
                            ui.close();
                        }
                    }
                });
            }
        }
        ui.separator();
    }

    pub(crate) fn terminal_preview(&mut self, ctx: &Context) {
        let Some(target) = ctx.data(|d| d.get_temp::<Target>(id())) else {
            return;
        };
        let mut go = false;
        let mut close = false;
        let room = ctx.screen_rect().size();
        let width = (room.x - 80.).clamp(80., 980.);
        let height = (room.y - 172.).clamp(30., 660.);
        let response = egui::Modal::new(id().with("dialog"))
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width(width);
                let terminal = self
                    .preview_panes(&target.path)
                    .find(|pane| pane.id() == target.pane);
                ui.horizontal(|ui| {
                    ui.heading("Terminal preview");
                    ui.weak(if terminal.is_some_and(|pane| pane.ended) {
                        "Session ended"
                    } else {
                        "Read only"
                    });
                });
                if let Some(terminal) = terminal {
                    let workspace = target.path.file_name().unwrap_or(target.path.as_os_str());
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "{} · {}",
                                workspace.to_string_lossy(),
                                terminal.label()
                            ))
                            .strong(),
                        )
                        .truncate(),
                    );
                    let shown = &mut terminal.pictures.borrow_mut();
                    terminal.session.with_pictures(|screen, held| {
                        grid(ui, screen, held, shown, vec2(width, height));
                    });
                } else {
                    ui.label("This terminal has closed.");
                }
                ui.horizontal(|ui| {
                    close = ui.button("Close preview").clicked();
                    if terminal.is_some() {
                        go = controls::primary_button(ui, true, "Go to terminal").clicked();
                    }
                });
            });
        if response.should_close() || close || go {
            ctx.data_mut(|d| d.remove::<Target>(id()));
            ctx.request_repaint();
        }
        if go {
            self.board_open = false;
            if self.workspace.as_ref() == Some(&target.path) {
                self.page = Page::Workbench;
                self.focus_agent_pane(&target.path, target.pane);
            } else {
                self.next = Some(Navigation::Activity(
                    target.path,
                    Some(crate::activity::ThreadKey::Terminal(target.pane)),
                ));
            }
        }
    }
}
