//! Resolve a saved normal window against today's desktop, after winit can
//! enumerate displays but before eframe shows its first frame.
mod native;
#[cfg(test)]
mod tests;

use crate::{egui, state::WindowState};
use egui::{Pos2, Rect, Vec2, vec2};
use egui_winit::winit::{
    dpi::{LogicalPosition, LogicalSize, PhysicalPosition, PhysicalSize},
    window::Window,
};

pub const APP_ID: &str = "ruca";

#[derive(Clone, Copy, PartialEq)]
enum Coordinates {
    /// Windows and X11 use absolute physical desktop coordinates.
    Pixels,
    /// AppKit uses one global point space regardless of backing scale.
    Points,
    /// Wayland owns the window origin.
    SizeOnly,
}

#[derive(Clone, Copy)]
struct Screen {
    bounds: Rect,
    work: Rect,
    /// Units in the rectangles per unzoomed UI point.
    scale: f32,
}

impl Screen {
    fn new(bounds: Rect, work: Rect, scale: f32) -> Option<Self> {
        if !work.is_finite() {
            return None;
        }
        let work = work.intersect(bounds);
        (bounds.is_finite()
            && bounds.is_positive()
            && work.is_finite()
            && work.is_positive()
            && scale.is_finite()
            && scale > 0.
            && (bounds.size() / scale).is_finite())
        .then_some(Self {
            bounds,
            work,
            scale,
        })
    }
}

#[derive(Clone, Copy)]
struct Frame {
    minimum: Vec2,
    maximum: Option<Vec2>,
    /// Startup size after eframe's own monitor limit.
    initial: Vec2,
    /// Non-client border and titlebar, measured on the hidden window.
    extra: Vec2,
    /// macOS profiles record the corner of the content rather than the frame.
    inset: Vec2,
}

#[derive(Debug, PartialEq)]
struct Placement {
    /// Logical inner size at application zoom 1.
    size: Vec2,
    /// Absolute desktop origin and units per point on the chosen display.
    position: Option<(Pos2, f32)>,
}

fn finite(v: Vec2) -> bool {
    v.is_finite() && v.abs().max_elem() < i32::MAX as f32
}

impl Frame {
    fn for_builder(builder: &egui::ViewportBuilder) -> Self {
        Self {
            initial: builder.inner_size.unwrap_or(vec2(1280., 800.)),
            minimum: builder.min_inner_size.unwrap_or_default(),
            maximum: builder.max_inner_size,
            extra: Vec2::ZERO,
            inset: Vec2::ZERO,
        }
    }

    fn size(&self, saved: Vec2, screen: Option<&Screen>) -> Vec2 {
        let available = screen.map_or(self.initial, |s| s.work.size() / s.scale - self.extra);
        saved
            .min(available)
            .min(self.maximum.unwrap_or(Vec2::INFINITY))
            .max(self.minimum)
    }

    fn placement(
        &self,
        saved: WindowState,
        coordinates: Coordinates,
        screens: &[Screen],
    ) -> Placement {
        let saved = saved.sanitized();
        let raw = saved.size.map(Vec2::from);
        // Keep the OS-selected origin on missing or disconnected displays.
        let fallback = Placement {
            size: self.size(raw.unwrap_or(self.initial), screens.first()),
            position: None,
        };
        let (Some(size), Some(position)) = (raw, saved.position.map(Vec2::from)) else {
            return fallback;
        };
        if coordinates == Coordinates::SizeOnly
            || size.x <= self.minimum.x
            || size.y <= self.minimum.y
        {
            return fallback;
        }
        let saved_scale = if coordinates == Coordinates::Pixels {
            saved.native_scale
        } else {
            None
        };
        let mut best = None;
        for screen in screens {
            // Before native_scale was saved, the display's own DPI is the
            // only available hypothesis. Never assume it began at (0, 0).
            let at = if coordinates == Coordinates::Pixels {
                // Reverse fractional DPI and zoom without moving the edge
                // across the visibility threshold by a fraction of a pixel.
                (position * saved_scale.unwrap_or(screen.scale)).round()
            } else {
                position - self.inset
            };
            let inner = self.size(size, Some(screen));
            let outer = (inner + self.extra) * screen.scale;
            if !finite(at) || !finite(outer) {
                continue;
            }
            let rect = Rect::from_min_size(at.to_pos2(), outer);
            let overlap = rect.intersect(screen.work).size() / screen.scale;
            if overlap.x < self.minimum.x * 0.5 || overlap.y < self.minimum.y * 0.5 {
                continue;
            }
            let same_size = saved.display.is_some_and(|old| {
                (screen.bounds.size() / screen.scale - Vec2::from(old))
                    .abs()
                    .max_elem()
                    <= 1.
            });
            let score = (overlap.x * overlap.y, same_size);
            if best.as_ref().is_none_or(|(previous, _)| score > *previous) {
                best = Some((
                    score,
                    Placement {
                        size: inner,
                        position: Some((rect.min, screen.scale)),
                    },
                ));
            }
        }
        best.map_or(fallback, |(_, chosen)| chosen)
    }
}

pub fn install(options: &mut eframe::NativeOptions, saved: WindowState) {
    if saved.size.is_none() && !saved.maximized {
        return;
    }
    // Keep unvalidated profile coordinates out of native window creation.
    // eframe's normal builder and egui-winit's mandatory updates run first.
    let previous = options.window_builder.take();
    options.window_builder = Some(Box::new(move |builder| {
        let builder = if let Some(configure) = previous {
            configure(builder)
        } else {
            builder
        };
        let frame = Frame::for_builder(&builder);
        egui_winit::on_next_window(APP_ID, move |window| {
            if saved.size.is_some() {
                apply(window, saved, frame);
            }
            if saved.maximized {
                window.set_maximized(true);
            }
            // Full screen remains deferred until the application frame.
        });
        builder
    }));
}

fn apply(window: &Window, saved: WindowState, mut frame: Frame) {
    let (coordinates, screens) = native::connected(window);
    let native = window.scale_factor() as f32;
    if !native.is_finite() || native <= 0. {
        return;
    }
    let outer = window.outer_size();
    let inner = window.inner_size();
    frame.extra = vec2(
        outer.width.saturating_sub(inner.width) as f32,
        outer.height.saturating_sub(inner.height) as f32,
    ) / native;
    if coordinates == Coordinates::Points {
        frame.inset = window
            .inner_position()
            .ok()
            .zip(window.outer_position().ok())
            .map(|(i, o)| vec2(i.x as f32 - o.x as f32, i.y as f32 - o.y as f32) / native)
            .unwrap_or_default()
            .clamp(Vec2::ZERO, frame.extra);
    }
    let Placement { size, position } = frame.placement(saved, coordinates, &screens);
    if coordinates == Coordinates::Pixels
        && let Some((at, scale)) = position
    {
        // Move first: the current monitor can have a different scale.
        window.set_outer_position(PhysicalPosition::new(at.x, at.y));
        if scale != native {
            let min = frame.minimum;
            window.set_min_inner_size(Some(LogicalSize::new(min.x, min.y)));
            if let Some(max) = frame.maximum {
                window.set_max_inner_size(Some(LogicalSize::new(max.x, max.y)));
            }
        }
        let _ = window.request_inner_size(PhysicalSize::new(size.x * scale, size.y * scale));
    } else {
        let _ = window.request_inner_size(LogicalSize::new(size.x, size.y));
        if let Some((at, _)) = position {
            window.set_outer_position(LogicalPosition::new(at.x, at.y));
        }
    }
}
