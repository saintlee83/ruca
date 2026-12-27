//! Orca's settings for how a terminal scrolls, shows its colors and takes the pointer.
use super::{Terminal, keyboard::ime};
use crate::{Desktop, tabs::Tab};
use eframe::egui::{
    Context, CursorIcon, Event, Id, MouseWheelUnit, Popup, Pos2, Rect, Response, Ui, Vec2,
};
use serde::{Deserialize, Serialize};

pub(crate) mod settings;

/// The defaults are Orca's.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Feel {
    /// The wheel over the scrollback, and how much further it goes while Alt is held.
    pub scroll_speed: f32,
    pub fast_scroll: f32,
    /// The wheel over a program that takes the mouse itself.
    pub tui_scroll: f32,
    pub scroll_on_input: bool,
    pub focus_follows_mouse: bool,
    pub hide_mouse: bool,
    pub trim_copy: bool,
    /// None is Automatic, which goes by the background, and 1 leaves every color alone.
    pub contrast: Option<f32>,
    pub bold_bright: bool,
    pub cursor_opacity: f32,
    pub image_previews: bool,
    /// The pictures that programs print.
    pub inline_images: bool,
    /// What a newer Ruca wrote here, kept for it.
    #[serde(flatten)]
    pub newer: serde_json::Map<String, serde_json::Value>,
}

impl Default for Feel {
    fn default() -> Self {
        Self {
            scroll_speed: 1.15,
            fast_scroll: 5.0,
            tui_scroll: 1.0,
            scroll_on_input: true,
            focus_follows_mouse: false,
            hide_mouse: false,
            trim_copy: true,
            contrast: None,
            bold_bright: true,
            cursor_opacity: 1.0,
            image_previews: true,
            inline_images: true,
            newer: Default::default(),
        }
    }
}

impl Feel {
    /// For a profile saved before there were these settings: its terminals keep their colors, and
    /// a copy stays what was selected.
    pub(crate) fn before() -> Self {
        Self {
            contrast: Some(1.0),
            bold_bright: false,
            trim_copy: false,
            ..Default::default()
        }
    }

    /// Within what the settings offer, whatever the file says.
    pub(crate) fn bounded(&self) -> Self {
        Self {
            scroll_speed: self.scroll_speed.clamp(0.5, 3.0),
            fast_scroll: self.fast_scroll.clamp(1.0, 10.0),
            tui_scroll: self.tui_scroll.clamp(1.0, 10.0).round(),
            contrast: self.contrast.map(|ratio| ratio.clamp(1.0, 21.0)),
            cursor_opacity: self.cursor_opacity.clamp(0.0, 1.0),
            ..self.clone()
        }
    }

    /// How fast the wheel goes: a program that takes the mouse has a speed of its own, which Alt
    /// leaves alone.
    pub(super) fn wheel(&self, taken: bool, alt: bool) -> f32 {
        match (taken, alt) {
            (true, _) => self.tui_scroll,
            (_, true) => self.scroll_speed * self.fast_scroll,
            _ => self.scroll_speed,
        }
    }
}

/// What a pane keeps for these settings from one frame to the next.
#[derive(Default)]
pub(super) struct State {
    /// The part of a row the small steps of a trackpad have left over.
    rest: f32,
    /// The user sent something, so the pane goes to its newest output where the settings say so.
    pub(super) sent: bool,
    /// Where the pointer came in, while it is over the pane, and whether that is dealt with.
    entered: Option<(Pos2, bool)>,
    /// Something was typed since the pointer last moved.
    pub(super) typed: bool,
}

/// The input of the pane that asks for the keyboard, and whether it has waited a frame.
type Asking = Option<(Id, bool)>;

/// Where a pane leaves that for [`Desktop::follow_pointer`].
fn asking() -> Id {
    Id::new("terminal-under-pointer")
}

impl State {
    /// The whole rows the wheel moved in this frame, up above zero.
    pub(super) fn rows(&mut self, ui: &Ui, page: f32, row: f32, speed: f32) -> isize {
        let line = ui.ctx().options(|o| o.input_options.line_scroll_speed);
        ui.input(|i| self.turned(&i.events, [line, page, row], speed))
    }

    fn turned(&mut self, events: &[Event], [line, page, row]: [f32; 3], speed: f32) -> isize {
        let mut turned = 0.0;
        for event in events {
            let Event::MouseWheel {
                unit,
                delta,
                modifiers,
            } = event
            else {
                continue;
            };
            // With Shift held macOS turns the wheel of a mouse sideways.
            let delta = if modifiers.shift || modifiers.alt {
                delta.x + delta.y
            } else {
                delta.y
            };
            let points = match unit {
                MouseWheelUnit::Point => delta,
                MouseWheelUnit::Line => delta * line,
                MouseWheelUnit::Page => delta * page,
            };
            let rows = points * speed / row;
            // macOS tells a slow notch as a part of a line; elsewhere only finer devices do that.
            let notch = cfg!(target_os = "macos") || delta.abs() >= 1.0;
            if *unit == MouseWheelUnit::Line && notch {
                self.rest = 0.0;
                turned += rows.signum() * rows.abs().ceil();
            } else {
                if self.rest * rows < 0.0 {
                    self.rest = 0.0;
                }
                self.rest += rows;
                turned += self.rest.trunc();
                self.rest = self.rest.fract();
            }
        }
        turned as isize
    }

    /// Orca's Focus follows mouse: a pane the pointer moves in asks for the keyboard, once each
    /// time the pointer comes in. A pane that comes under a resting pointer does not, nor one the
    /// pointer drags or selects across, or crosses while the window is behind another. A key that
    /// is held goes on, and is let go, where it was pressed.
    pub(super) fn follow_pointer(&mut self, ui: &Ui, response: &Response, on: bool) {
        let ctx = ui.ctx();
        let over = on
            && ui.rect_contains_pointer(response.rect)
            && !Popup::is_any_open(ctx)
            && ctx.memory(|m| m.top_modal_layer().is_none());
        let Some(at) = ctx.pointer_latest_pos().filter(|_| over) else {
            self.entered = None;
            return;
        };
        let (from, done) = self.entered.get_or_insert((at, false));
        // What takes the keyboard from this pane later is not undone by a nudge of the mouse.
        *done |= response.has_focus()
            || ui.input(|i| !i.focused || i.pointer.any_down() || i.pointer.any_released());
        if !*done && *from != at && ui.input(|i| i.keys_down.is_empty()) {
            *done = true;
            let ask: Asking = Some((response.id, false));
            ctx.data_mut(|d| d.insert_temp(asking(), ask));
        }
    }

    /// Orca's Hide mouse while typing: until the pointer moves or is used, or the pane loses the
    /// keyboard.
    pub(super) fn hide_pointer(&mut self, ui: &Ui, pane: Rect, on: bool) {
        self.typed &= on
            && ui.input(|i| {
                let p = &i.pointer;
                p.has_pointer() && p.delta() == Vec2::ZERO && !p.any_pressed()
            });
        if self.typed && ui.rect_contains_pointer(pane) {
            ui.ctx().set_cursor_icon(CursorIcon::None);
        }
    }
}

impl Terminal {
    /// Its grid has the keyboard, with no unfinished character that a change would lose.
    fn lets_go(&self, focused: Id) -> bool {
        !self.chat_visible() && self.input_id() == focused && self.preedit.is_empty()
    }
}

impl Desktop {
    /// Hands the keyboard from one terminal to the one the pointer moved in. Everything is drawn
    /// by now, so that no key reaches both or neither. A text field or a list keeps it, as does
    /// a terminal with an unfinished character.
    pub(crate) fn follow_pointer(&mut self, ctx: &Context) {
        let asked = ctx.data_mut(|d| d.remove_temp::<Asking>(asking()));
        // The choices for a link and the list of tabs are menus that egui does not know as such.
        let menu = self.link_actions.is_some() || self.switcher.is_some();
        let Some((input, waited)) = asked.flatten().filter(|_| !menu) else {
            return;
        };
        let tabs = self
            .workspace
            .as_ref()
            .and_then(|path| self.benches.get_mut(path));
        let (Some(tabs), Some(from)) = (tabs, ctx.memory(|m| m.focused())) else {
            return;
        };
        if from == input
            || !tabs
                .terminals()
                .any(|split| split.leaves().iter().any(|pane| pane.lets_go(from)))
        {
            return;
        }
        if !waited && ime::unsettled(ctx) {
            // The character is finished, but may arrive only in the next frame.
            let ask: Asking = Some((input, true));
            ctx.data_mut(|d| d.insert_temp(asking(), ask));
            ctx.request_repaint();
            return;
        }
        let Some(index) = tabs.list.iter().position(|tab| {
            matches!(tab, Tab::Terminal(split)
                if split.leaves().iter().any(|pane| pane.input_id() == input))
        }) else {
            return;
        };
        // The commands for a tab group go to this one now, as after a click.
        if tabs.front != index
            && tabs
                .group_fronts()
                .is_some_and(|(a, b)| a == index || b == index)
        {
            tabs.focus(index);
        }
        if let Tab::Terminal(split) = &mut tabs.list[index] {
            for pane in split.leaves_mut() {
                pane.last_active = pane.input_id() == input;
                pane.focused = pane.last_active;
                // Unlike a click, this leaves a selection alone.
                pane.focus = false;
            }
        }
        ctx.memory_mut(|m| m.request_focus(input));
        // For Ctrl+C or a picture pasted before that terminal is drawn again.
        #[cfg(any(not(target_os = "macos"), test))]
        egui_winit::clipboard::retain_copy_cut_keys(ctx, input);
        super::image_paste::arm(ctx, input);
    }
}

#[cfg(test)]
mod tests;
