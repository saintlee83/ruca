//! Whether things move: the one place that knows the system's wish for less motion.
//!
//! egui folds, switches, fades and scrolls by its style, which is set here. What the program
//! moves itself asks how long to take, or for the time to be drawn at: what stands still asks for
//! no frames either.

use eframe::egui::{
    self, Context, Id, Rect, Response, Sense, Ui, WidgetInfo, WidgetType, style::ScrollAnimation,
};
use std::time::Duration;

/// Whether what would move stands still, or changes at once.
pub fn calm(ctx: &Context) -> bool {
    ctx.data(|d| d.get_temp(Id::new("calm-motion")))
        .unwrap_or(false)
}

/// How long a movement of `seconds` takes.
pub fn time(ctx: &Context, seconds: f32) -> f32 {
    if calm(ctx) { 0.0 } else { seconds }
}

/// The time to draw at what turns or runs for as long as it is shown, and its next frame `after`
/// that. It stands still at 0.
pub fn clock(ctx: &Context, after: Duration) -> f64 {
    if calm(ctx) {
        return 0.0;
    }
    crate::status_bar::animate(ctx, after);
    ctx.input(|i| i.time)
}

/// egui's spinner, but for one that stands still.
#[derive(Default)]
pub struct Spinner {
    size: Option<f32>,
}

impl Spinner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn size(self, size: f32) -> Self {
        Self { size: Some(size) }
    }

    pub fn paint_at(&self, ui: &Ui, rect: Rect) {
        if !calm(ui.ctx()) {
            return egui::Spinner::new().paint_at(ui, rect);
        }
        let radius = rect.height() / 2.0 - 2.0;
        let arc = (0..=24_u8).map(|at| {
            let angle = f32::from(at) / 32.0 * std::f32::consts::TAU;
            rect.center() + radius * egui::Vec2::angled(angle)
        });
        let stroke = egui::Stroke::new(3.0, ui.visuals().strong_text_color());
        ui.painter().add(egui::Shape::line(arc.collect(), stroke));
    }
}

impl egui::Widget for Spinner {
    fn ui(self, ui: &mut Ui) -> Response {
        let size = self.size.unwrap_or(ui.spacing().interact_size.y);
        let (rect, response) = ui.allocate_exact_size(egui::vec2(size, size), Sense::hover());
        response.widget_info(|| WidgetInfo::new(WidgetType::ProgressIndicator));
        self.paint_at(ui, rect);
        response
    }
}

pub fn spinner(ui: &mut Ui) -> Response {
    ui.add(Spinner::new())
}

pub(crate) fn set_calm(ctx: &Context, calm: bool) {
    ctx.data_mut(|d| d.insert_temp(Id::new("calm-motion"), calm));
    let usual = egui::Style::default();
    ctx.all_styles_mut(|style| {
        (style.animation_time, style.scroll_animation) = if calm {
            (0.0, ScrollAnimation::none())
        } else {
            (usual.animation_time, usual.scroll_animation)
        };
    });
}

/// What the system said last, until the frame loop takes it, and whether the window had the
/// keyboard in the last frame.
#[derive(Clone, Copy, Default)]
struct System {
    focused: Option<bool>,
    /// It is to be asked, as soon as it has answered the question before.
    due: bool,
    asking: bool,
    said: Option<bool>,
}

/// Follows the system. Only the window itself calls this: a test must not depend on the machine.
///
/// shortcut: the system is asked at the start and as the window gets the keyboard, so a change
/// made while it has it waits for the next time; take the system's own notice if that is too late.
pub fn follow(ctx: &Context) {
    follow_with(ctx, reduced);
}

fn follow_with(ctx: &Context, ask: impl FnOnce() -> Option<bool> + Send + 'static) {
    let id = Id::new("system-motion");
    let focused = ctx.input(|i| i.focused);
    let (asks, said) = ctx.data_mut(|d| {
        let system = d.get_temp_mut_or_default::<System>(id);
        let before = system.focused.replace(focused);
        system.due |= before.is_none_or(|before| focused && !before);
        let asks = system.due && !system.asking;
        if asks {
            (system.due, system.asking) = (false, true);
        }
        (asks, system.said.take())
    });
    if let Some(said) = said.filter(|said| *said != calm(ctx)) {
        set_calm(ctx, said);
    }
    if asks {
        let ctx = ctx.clone();
        // It can take a program to ask.
        std::thread::spawn(move || {
            let said = ask();
            ctx.data_mut(|d| {
                let system = d.get_temp_mut_or_default::<System>(id);
                (system.asking, system.said) = (false, said);
            });
            ctx.request_repaint();
        });
    }
}

/// Reduce motion in the accessibility settings.
#[cfg(target_os = "macos")]
fn reduced() -> Option<bool> {
    objc2::rc::autoreleasepool(|_| {
        let system = objc2_app_kit::NSWorkspace::sharedWorkspace();
        Some(system.accessibilityDisplayShouldReduceMotion())
    })
}

/// Animation effects under Accessibility, Visual effects.
#[cfg(windows)]
fn reduced() -> Option<bool> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
    };
    let mut moves: windows_sys::core::BOOL = 1;
    // SAFETY: This query writes one BOOL, and `moves` lives through the call.
    let told =
        unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut moves).cast(), 0) };
    (told != 0).then_some(moves == 0)
}

/// GNOME's Reduce animation. A desktop without the setting, or without the program that reads it,
/// has no answer.
#[cfg(not(any(target_os = "macos", windows)))]
fn reduced() -> Option<bool> {
    let mut ask = std::process::Command::new("gsettings");
    ask.args(["get", "org.gnome.desktop.interface", "enable-animations"])
        .stdin(std::process::Stdio::null());
    let said = ruca_workspace::output_within(&mut ask, Duration::from_secs(5)).ok()?;
    match said.stdout.trim_ascii() {
        b"false" => Some(true),
        b"true" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
