//! The transform belongs to the file tab. The image and decoder only live
//! while the pane is visible, including during animated playback.
use super::{Desktop, Icon, Path, controls, egui, theme};
use crate::image_decode::Playback;
use egui::{Color32, Context, Id, Pos2, Rect, Sense, Ui, Vec2, vec2};

const STEP: f32 = 1.25;

fn id(workspace: &Path, file: &Path) -> Id {
    Id::new(("image-viewer", workspace, file))
}

#[derive(Default, Clone, Copy)]
struct PendingZoom {
    reset: bool,
    steps: i32,
}

// Shortcuts run before the toolbar is drawn. Remember this image's exact controls
// so keyboard focus on a button stays local, even with two visible viewers.
#[derive(Clone)]
struct Toolbar([Id; 6]);

pub(super) fn zoom_key(ctx: &Context, workspace: &Path, file: &Path, step: f32) -> bool {
    let id = id(workspace, file);
    if egui::Popup::is_any_open(ctx)
        || ctx.memory(|m| {
            m.top_modal_layer().is_some()
                || m.focused().is_some_and(|owner| {
                    owner != id
                        && !m
                            .data
                            .get_temp::<Toolbar>(id)
                            .is_some_and(|toolbar| toolbar.0.contains(&owner))
                })
        })
    {
        return false;
    }
    ctx.data_mut(|d| {
        let pending = d.get_temp_mut_or_default::<PendingZoom>(id);
        if step == 0. {
            pending.reset = true;
            pending.steps = 0;
        } else {
            pending.steps = (pending.steps + step as i32).clamp(-64, 64);
        }
    });
    ctx.request_repaint();
    true
}

#[derive(Clone, Copy)]
pub(crate) struct View {
    pub size: Vec2,
    // Relative to the fit. The center is expressed in original image pixels.
    zoom: f32,
    center: Vec2,
}

impl View {
    pub fn new(size: Vec2) -> Self {
        Self {
            size,
            zoom: 1.,
            center: size / 2.,
        }
    }

    pub fn fit_scale(&self, area: Rect, vector: bool) -> f32 {
        let inner = area.size() - Vec2::splat(32.).min(area.size() * 0.5);
        let ratio = inner / self.size;
        let scale = ratio.x.min(ratio.y).max(f32::EPSILON);
        if vector { scale } else { scale.min(1.) }
    }

    pub fn contain(&mut self, area: Rect, fit: f32) {
        self.zoom = self
            .zoom
            .clamp(0.25_f32.min(1. / fit), 8.0_f32.max(1. / fit));
        let margin = (area.size() / (fit * self.zoom)).min(self.size) * 0.5;
        self.center = self.center.max(margin).min(self.size - margin);
    }

    fn zoom_at(&mut self, area: Rect, fit: f32, zoom: f32, at: Pos2) {
        let before = fit * self.zoom;
        self.zoom = zoom.clamp(0.25_f32.min(1. / fit), 8.0_f32.max(1. / fit));
        self.center += (at - area.center()) * (1. / before - 1. / (fit * self.zoom));
        self.contain(area, fit);
    }

    pub fn step(&mut self, area: Rect, fit: f32, reset: bool, steps: i32) {
        if reset {
            *self = Self::new(self.size);
        }
        self.zoom_at(area, fit, self.zoom * STEP.powi(steps), area.center());
    }

    pub fn rect(&self, area: Rect, fit: f32) -> Rect {
        let scale = fit * self.zoom;
        Rect::from_min_size(area.center() - self.center * scale, self.size * scale)
    }

    pub fn interact(&mut self, response: &egui::Response, fit: f32) {
        let area = response.rect;
        let ctx = &response.ctx;
        if response.hovered()
            && let Some(point) = response.hover_pos()
        {
            let (zoom, scroll, alt) = ctx.input(|i| {
                let mut zoom = 1.0_f32;
                for event in &i.events {
                    match event {
                        egui::Event::Zoom(amount) => zoom *= amount,
                        egui::Event::MouseWheel {
                            unit,
                            delta,
                            modifiers,
                        } if modifiers.ctrl || modifiers.command => {
                            let pixels = delta.y
                                * match unit {
                                    egui::MouseWheelUnit::Line => 16.,
                                    egui::MouseWheelUnit::Page => 800.,
                                    egui::MouseWheelUnit::Point => 1.,
                                };
                            zoom *= (pixels.clamp(-100., 100.) / 150.).exp();
                        }
                        _ => {}
                    }
                }
                (zoom, i.smooth_scroll_delta, i.modifiers.alt)
            });
            if zoom != 1. {
                self.zoom_at(area, fit, self.zoom * zoom, point);
            } else if scroll != Vec2::ZERO {
                self.center -= scroll / (fit * self.zoom);
                self.contain(area, fit);
            }
            let fitted = (self.zoom - 1.).abs() < 0.001;
            if response.clicked() && !alt && self.rect(area, fit).contains(point) {
                if fitted {
                    self.zoom_at(area, fit, 1. / fit, point);
                } else {
                    *self = Self::new(self.size);
                }
            }
            if alt {
                ctx.set_cursor_icon(egui::CursorIcon::Grab);
            } else if self.rect(area, fit).contains(point) && (!fitted || fit != 1.) {
                ctx.set_cursor_icon(if fitted && fit < 1. {
                    egui::CursorIcon::ZoomIn
                } else {
                    egui::CursorIcon::ZoomOut
                });
            }
        }
        if response.dragged_by(egui::PointerButton::Primary) {
            self.center -= response.drag_delta() / (fit * self.zoom);
            self.contain(area, fit);
            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
        }
    }
}

/// The zoom controls of a picture, by their IDs.
pub(crate) fn zoom_bar(ui: &mut Ui, view: &mut View, area: Rect, fit: f32, ready: bool) -> [Id; 4] {
    ui.add_enabled_ui(ready, |ui| {
        let mut next = None;
        let minus = controls::small_icon_button(ui, Icon::Minus, "Zoom out");
        if minus.clicked() {
            next = Some(view.zoom / STEP);
        }
        let fit_button = controls::ghost_button(ui, true, "Fit").on_hover_text("Fit to view");
        if fit_button.clicked() {
            *view = View::new(view.size);
        }
        let plus = controls::small_icon_button(ui, Icon::Plus, "Zoom in");
        if plus.clicked() {
            next = Some(view.zoom * STEP);
        }
        let percent = if ready {
            format!("{:.0}%", 100. * view.zoom * fit)
        } else {
            "—".to_owned()
        };
        let actual = ui.button(percent).on_hover_text("Actual Size");
        ui.ctx()
            .accesskit_node_builder(actual.id, |node| node.set_label("Actual Size"));
        if actual.clicked() {
            next = Some(1. / fit);
        }
        if let Some(zoom) = next {
            view.zoom_at(area, fit, zoom, area.center());
        }
        [minus.id, fit_button.id, plus.id, actual.id]
    })
    .inner
}

/// Command with plus, minus or zero: a step up or down, or zero for the size it starts at.
pub(crate) fn zoom_step(ctx: &Context) -> Option<f32> {
    let command = egui::Modifiers::COMMAND;
    ctx.input_mut(|i| {
        // egui lets Shift and Alt pass when matching; with them these are other keys.
        if i.modifiers.alt {
            return None;
        }
        let shift = i.modifiers.shift;
        if i.consume_key(command, egui::Key::Plus)
            || i.consume_key(command, egui::Key::Equals)
            || i.consume_key(command | egui::Modifiers::SHIFT, egui::Key::Equals)
        {
            Some(1.0)
        } else if !shift && i.consume_key(command, egui::Key::Minus) {
            Some(-1.0)
        } else if !shift && i.consume_key(command, egui::Key::Num0) {
            Some(0.0)
        } else {
            None
        }
    })
}

impl Desktop {
    pub(super) fn picture(&mut self, ui: &mut Ui, workspace: &Path, file: &Path) {
        let Some(explorer) = &self.explorer else {
            return;
        };
        let p = theme::palette(ui.ctx());
        let id = id(workspace, file);
        let key = workspace.join(file);
        let vector = file
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("svg"));
        let picture = self.pictures.entry(key.clone()).or_insert_with(|| {
            let revision = explorer.revisions([file].into_iter());
            let root = explorer.root.try_clone();
            let path = file.to_owned();
            let mut picture = Playback::start(vector, move || {
                crate::document::read_file(&root?, &path, 16 << 20)
            });
            picture.revision = revision.and_then(|now| *now.get(file)?);
            picture
        });
        picture.update(ui.ctx(), egui::TextureOptions::LINEAR);
        let size = vec2(
            ui.available_width(),
            (ui.available_height() - 34. - ui.spacing().item_spacing.y).max(1.),
        );
        let (_, area) = ui.allocate_space(size);
        let canvas = ui.interact(area, id, Sense::click_and_drag());
        canvas.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Image, true, file.display().to_string())
        });
        let mut copy = false;
        let mut reload = false;
        let ready = picture.error.is_none() && picture.image.is_some();
        let size = picture
            .image
            .as_ref()
            .map_or(Vec2::splat(1.), |i| i.source_size);
        let mut view = ui
            .data(|d| d.get_temp::<View>(id))
            .filter(|v| v.size == size)
            .unwrap_or_else(|| View::new(size));
        let fit = view.fit_scale(area, vector);
        view.contain(area, fit);
        if ready {
            if let Some(pending) = ui.data_mut(|d| d.remove_temp::<PendingZoom>(id)) {
                view.step(area, fit, pending.reset, pending.steps);
            }
            view.interact(&canvas, fit);
            canvas.context_menu(|ui| {
                if controls::menu_item(ui, Icon::Copy, "Copy Image").clicked() {
                    copy = true;
                    ui.close();
                }
            });
        }
        ui.push_id(id, |ui| {
            controls::bar(ui, 34., 8., p.card, |ui| {
                ui.spacing_mut().item_spacing.x = 4.;
                let compact = ui.available_width() < 460.;
                let [minus, fit_id, plus, actual] = zoom_bar(ui, &mut view, area, fit, ready);
                let refresh = controls::small_icon_button(ui, Icon::Refresh, "Reload");
                reload = refresh.clicked();
                let export = ui
                    .add_enabled_ui(ready, |ui| {
                        if compact {
                            controls::small_icon_button(ui, Icon::Copy, "Copy as PNG")
                        } else {
                            controls::ghost_button(ui, true, "Copy as PNG")
                        }
                    })
                    .inner;
                copy |= export.clicked();
                ui.data_mut(|d| {
                    d.insert_temp(
                        id,
                        Toolbar([minus, fit_id, plus, actual, refresh.id, export.id]),
                    )
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ready && ui.available_width() > 150. {
                        ui.weak(format!(
                            "{} × {}   {:.1} KiB",
                            size.x,
                            size.y,
                            picture.bytes as f32 / 1024.
                        ));
                    }
                    if ui.available_width() > 30. {
                        let copied = ui
                            .data(|d| d.get_temp::<f64>(id.with("copied")))
                            .is_some_and(|end| end > ui.input(|i| i.time));
                        let title = if copied {
                            "Copied picture".into()
                        } else {
                            file.display().to_string()
                        };
                        ui.add(egui::Label::new(title).truncate());
                    }
                });
            })
        });
        if reload {
            self.pictures.remove(&key);
            ui.ctx().request_repaint();
            return;
        }
        let painter = ui.painter_at(area);
        let display = view.rect(area, fit);
        if ready && vector {
            picture.display_svg(ui.ctx(), display.size());
        }
        if ready && let (Some(texture), Some(image)) = (&picture.texture, &picture.image) {
            painter.image(
                texture.id(),
                display,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1., 1.)),
                Color32::WHITE,
            );
            ui.data_mut(|d| d.insert_temp(id, view));
            if copy {
                let mut image = (**image).clone();
                // The clipboard wants the colors as they are. egui keeps them multiplied with
                // their alpha, and hands on what it is given.
                for pixel in &mut image.pixels {
                    let [r, g, b, a] = pixel.to_srgba_unmultiplied();
                    *pixel = Color32::from_rgba_premultiplied(r, g, b, a);
                }
                ui.ctx().copy_image(image);
                // A bottom-right toast would occlude controls in a split pane.
                let end = ui.input(|i| i.time) + 2.;
                ui.data_mut(|d| d.insert_temp(id.with("copied"), end));
                ui.ctx().request_repaint();
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_secs(2));
            }
        } else {
            ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
                ui.centered_and_justified(|ui| {
                    if let Some(error) = &picture.error {
                        ui.label(format!("Failed to load file preview\n{error}"));
                    } else {
                        ui.label("Loading preview…");
                    }
                });
            });
        }
    }
}

#[cfg(test)]
mod tests;
