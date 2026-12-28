//! One Find bar per embedded page. The native callback can arrive after
//! another search, a navigation, a close or a replacement web view.
use super::{Page, egui};
use crate::{controls, icons::Icon, theme};

#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum Result {
    #[default]
    Idle,
    Searching,
    Match,
    Empty,
    Unsupported,
}

#[derive(Default)]
pub(super) struct Find {
    pub open: bool,
    focus: bool,
    text: String,
    sensitive: bool,
    next_at: Option<f64>,
    request: u64,
    result: Result,
    marked: bool,
}

impl Find {
    pub fn open(&mut self) {
        let reopening = !self.open;
        self.open = true;
        self.focus = true;
        if reopening {
            self.loaded();
        }
    }

    pub fn close(&mut self, page: &Page) {
        self.open = false;
        self.focus = false;
        self.marked = false;
        self.reset(page);
    }

    fn reset(&mut self, page: &Page) {
        self.next_at = None;
        self.request = self.request.wrapping_add(1);
        if self.result != Result::Idle
            && let (Some(native), Some(view)) = (&page.native, &page.view)
        {
            native.find(view, "", false, false, self.request);
        }
        self.result = Result::Idle;
    }

    pub fn changed_page(&mut self) {
        self.request = self.request.wrapping_add(1);
        self.result = Result::Idle;
        self.next_at = None;
    }

    pub fn loaded(&mut self) {
        if self.open && !self.text.is_empty() {
            self.next_at = Some(0.);
        }
    }

    pub fn found(&mut self, request: u64, matched: Option<bool>) {
        if request == self.request && self.open && self.result == Result::Searching {
            self.result = match matched {
                Some(true) => Result::Match,
                Some(false) => Result::Empty,
                None => Result::Unsupported,
            };
        }
    }

    fn submit(&mut self, page: &Page, backwards: bool) {
        self.next_at = None;
        if self.text.is_empty() {
            self.reset(page);
            return;
        }
        let (Some(native), Some(view)) = (&page.native, &page.view) else {
            self.result = Result::Idle;
            return;
        };
        self.request = self.request.wrapping_add(1);
        self.result = Result::Searching;
        native.find(view, &self.text, backwards, self.sensitive, self.request);
    }

    /// The native view overlays egui. Allocate height for the bar before
    /// the view is positioned, even in narrow or vertically split panes.
    pub fn show(&mut self, ui: &mut egui::Ui, page: &Page, id: egui::Id, focused: bool) {
        use egui::{Key, Modifiers};
        if !self.open {
            return;
        }
        let p = theme::palette(ui.ctx());
        let owns = ui.memory(|m| m.has_focus(id));
        let committing = controls::ime_navigation(ui, &mut self.marked, owns);
        let mut close = focused
            && !self.marked
            && !committing
            && !crate::focus::in_menu(ui.ctx())
            && !crate::focus::elsewhere(ui.ctx(), ui.max_rect())
            && ui.memory(|m| {
                m.top_modal_layer().is_none() && (m.has_focus(id) || m.focused().is_none())
            })
            && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
        let mut step = if owns && !self.marked && !committing {
            ui.input_mut(|input| {
                if input.consume_key(Modifiers::SHIFT, Key::Enter) {
                    Some(true)
                } else if input.consume_key(Modifiers::NONE, Key::Enter) {
                    Some(false)
                } else {
                    None
                }
            })
        } else {
            None
        };
        let now = ui.input(|i| i.time);
        controls::strip(ui, crate::theme::TOOLBAR_HEIGHT, 8., |ui| {
            ui.spacing_mut().item_spacing.x = 3.;
            let width = ui.available_width();
            let show_result = width > 310.;
            let show_case = width > 180.;
            let reserve =
                84. + if show_case { 35. } else { 0. } + if show_result { 88. } else { 0. };
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.text)
                    .id(id)
                    .hint_text("Find in page")
                    .char_limit(4096)
                    .desired_width((width - reserve).clamp(30., 460.)),
            );
            controls::keep_ime_focus(&field, self.marked);
            ui.ctx()
                .accesskit_node_builder(field.id, |node| node.set_label("Find in page"));
            if focused && std::mem::take(&mut self.focus) {
                super::select_all(ui.ctx(), &field, &self.text);
            }
            let mut changed = field.changed();
            if show_result {
                let label = match self.result {
                    Result::Idle => "",
                    Result::Searching => "Searching…",
                    Result::Empty => "No matches",
                    Result::Match => "Match found",
                    Result::Unsupported => "Unavailable",
                };
                let color = if self.result == Result::Empty {
                    p.destructive
                } else {
                    p.muted_foreground
                };
                let text = egui::RichText::new(label).size(11.5).color(color);
                let result = ui.add_sized([84., 20.], egui::Label::new(text).truncate());
                controls::say_label(&result, ui, label);
            }
            if show_case {
                let case = ui
                    .selectable_label(self.sensitive, "Aa")
                    .on_hover_text("Match case");
                ui.ctx()
                    .accesskit_node_builder(case.id, |node| node.set_label("Match case"));
                if case.clicked() {
                    self.sensitive = !self.sensitive;
                    changed = true;
                    field.request_focus();
                }
            }
            if changed {
                self.request = self.request.wrapping_add(1);
                if self.text.is_empty() {
                    self.reset(page);
                } else {
                    self.result = Result::Searching;
                    self.next_at = Some(now + 0.2);
                }
            }
            for (icon, name, previous) in [
                (Icon::ChevronUp, "Previous match", true),
                (Icon::ChevronDown, "Next match", false),
            ] {
                if ui
                    .add_enabled_ui(!self.text.is_empty(), |ui| {
                        controls::small_icon_button(ui, icon, name)
                    })
                    .inner
                    .clicked()
                {
                    step = Some(previous);
                    field.request_focus();
                }
            }
            close |= controls::small_icon_button(ui, Icon::Close, "Close Find").clicked();
        });
        if close {
            self.close(page);
            ui.memory_mut(|m| m.surrender_focus(id));
            if let Some(view) = &page.view {
                let _ = view.focus();
            }
        } else if let Some(backwards) = step {
            self.submit(page, backwards);
        } else if let Some(when) = self.next_at
            && !self.marked
        {
            if now >= when {
                self.submit(page, false);
            } else {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_secs_f64(when - now));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_results_do_not_land_after_an_edit_or_replacement() {
        let mut find = Find {
            open: true,
            request: 2,
            result: Result::Searching,
            ..Default::default()
        };
        find.found(1, Some(false));
        assert!(find.result == Result::Searching);
        find.found(2, Some(true));
        assert!(find.result == Result::Match);
        find.changed_page();
        find.found(2, Some(false));
        assert!(find.result == Result::Idle);
        find.close(&Page::default());
        find.found(find.request, Some(true));
        assert!(find.result == Result::Idle);
    }
}
