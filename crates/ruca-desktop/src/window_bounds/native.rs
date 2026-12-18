//! Work areas use the same coordinate system winit reports for the
//! top-left of a window. Put the system-selected monitor first.
use super::{Coordinates, Rect, Screen, Window, vec2};
use crate::egui::pos2;

#[cfg(target_os = "macos")]
fn cocoa(rect: objc2_foundation::NSRect, primary_top: f64) -> Rect {
    Rect::from_min_size(
        pos2(
            rect.origin.x as f32,
            (primary_top - rect.origin.y - rect.size.height) as f32,
        ),
        vec2(rect.size.width as f32, rect.size.height as f32),
    )
}

#[cfg(target_os = "macos")]
pub(super) fn connected(window: &Window) -> (Coordinates, Vec<Screen>) {
    use egui_winit::winit::platform::macos::MonitorHandleExtMacOS;
    use objc2::{MainThreadMarker, rc::Retained};
    use objc2_app_kit::NSScreen;
    let Some(mtm) = MainThreadMarker::new() else {
        return (Coordinates::Points, vec![]);
    };
    let screens = NSScreen::screens(mtm);
    // AppKit's y axis points up. Its first screen defines the global
    // origin even when the active window lives on another display.
    let Some(primary) = screens.firstObject() else {
        return (Coordinates::Points, vec![]);
    };
    let frame = primary.frame();
    let top = frame.origin.y + frame.size.height;
    let current = window.current_monitor().and_then(|m| m.ns_screen());
    let mut screens = screens.to_vec();
    screens.sort_by_key(|s| Some(Retained::as_ptr(s).cast_mut().cast()) != current);
    let live = screens
        .into_iter()
        .filter_map(|screen| {
            Screen::new(
                cocoa(screen.frame(), top),
                cocoa(screen.visibleFrame(), top),
                1.,
            )
        })
        .collect();
    (Coordinates::Points, live)
}

#[cfg(target_os = "windows")]
fn work_area(monitor: &egui_winit::winit::monitor::MonitorHandle) -> Option<Rect> {
    use egui_winit::winit::platform::windows::MonitorHandleExtWindows;
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO};
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: winit supplies this display handle. The initialized output
    // structure has its required size and lives through this synchronous call.
    if unsafe { GetMonitorInfoW(monitor.hmonitor() as *mut _, &mut info) } == 0 {
        return None;
    }
    let area = info.rcWork;
    Some(Rect::from_min_max(
        pos2(area.left as f32, area.top as f32),
        pos2(area.right as f32, area.bottom as f32),
    ))
}

#[cfg(not(target_os = "macos"))]
pub(super) fn connected(window: &Window) -> (Coordinates, Vec<Screen>) {
    let current = window
        .current_monitor()
        .or_else(|| window.primary_monitor());
    let mut monitors = window.available_monitors().collect::<Vec<_>>();
    monitors.sort_by_key(|m| Some(m) != current.as_ref());
    #[cfg(target_os = "linux")]
    let (coordinates, work) = x11::desktop(window);
    #[cfg(not(target_os = "linux"))]
    let coordinates = Coordinates::Pixels;
    let live = monitors
        .into_iter()
        .filter_map(|monitor| {
            let size = monitor.size();
            let at = monitor.position();
            let frame = Rect::from_min_size(
                pos2(at.x as f32, at.y as f32),
                vec2(size.width as f32, size.height as f32),
            );
            #[cfg(target_os = "linux")]
            let usable = x11::per_monitor(frame, &work);
            #[cfg(target_os = "windows")]
            let usable = work_area(&monitor)?;
            #[cfg(not(any(target_os = "linux", target_os = "windows")))]
            let usable = frame;
            Screen::new(frame, usable, monitor.scale_factor() as f32)
        })
        .collect();
    (coordinates, live)
}

#[cfg(any(target_os = "linux", all(test, target_os = "macos")))]
mod x11 {
    use super::*;
    use egui_winit::winit::raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
    use x11rb::{
        connection::Connection,
        protocol::xproto::{AtomEnum, ConnectionExt},
    };

    pub(super) fn desktop(window: &Window) -> (Coordinates, Vec<Rect>) {
        // A Wayland session can also expose DISPLAY. Use winit's actual
        // backend and never synthesize a global position on Wayland.
        let screen = match window.display_handle().ok().map(|h| h.as_raw()) {
            Some(RawDisplayHandle::Xlib(x)) => x.screen,
            Some(RawDisplayHandle::Xcb(x)) => x.screen,
            _ => return (Coordinates::SizeOnly, vec![]),
        };
        (Coordinates::Pixels, work_areas(screen).unwrap_or_default())
    }

    fn work_areas(screen: i32) -> Option<Vec<Rect>> {
        let (conn, _) = x11rb::connect(None).ok()?;
        let root = conn.setup().roots.get(usize::try_from(screen).ok()?)?.root;
        let read = |name: &[u8], offset, count| -> Option<Vec<u32>> {
            let atom = conn.intern_atom(true, name).ok()?.reply().ok()?.atom;
            if atom == 0 {
                return None;
            }
            let property = conn
                .get_property(false, root, atom, AtomEnum::CARDINAL, offset, count)
                .ok()?
                .reply()
                .ok()?;
            Some(property.value32()?.collect())
        };
        let desktop = read(b"_NET_CURRENT_DESKTOP", 0, 1)
            .and_then(|v| v.first().copied())
            .unwrap_or(0);
        let separate = format!("_GTK_WORKAREAS_D{desktop}");
        if let Some(gtk) = read(separate.as_bytes(), 0, 4096) {
            let areas = decode(&gtk);
            if !areas.is_empty() {
                return Some(areas);
            }
        }
        // EWMH describes one desktop-wide rectangle for each workspace.
        Some(decode(&read(b"_NET_WORKAREA", desktop.checked_mul(4)?, 4)?))
    }

    fn decode(values: &[u32]) -> Vec<Rect> {
        values
            .chunks_exact(4)
            .filter_map(|entry| {
                let origin = pos2(entry[0] as i32 as f32, entry[1] as i32 as f32);
                let size = vec2(entry[2] as f32, entry[3] as f32);
                (size.x > 0. && size.y > 0.).then(|| Rect::from_min_size(origin, size))
            })
            .collect()
    }

    pub(super) fn per_monitor(frame: Rect, work: &[Rect]) -> Rect {
        work.iter()
            .map(|area| frame.intersect(*area))
            .filter(Rect::is_positive)
            .max_by(|a, b| a.area().total_cmp(&b.area()))
            .unwrap_or(frame)
    }

    #[test]
    fn window_bounds_x11_respects_each_monitors_work_area() {
        let _adapter: fn(&Window) -> (Coordinates, Vec<Rect>) = desktop;
        let left = Rect::from_min_size(pos2(-1000., 0.), vec2(1000., 800.));
        let right = Rect::from_min_size(pos2(0., 0.), vec2(1000., 800.));
        let work = decode(&[(-1000i32) as u32, 30, 1000, 750, 0, 0, 1000, 740]);
        assert_eq!(per_monitor(left, &work), work[0]);
        assert_eq!(per_monitor(right, &work), work[1]);
        let global = decode(&[(-1000i32) as u32, 16, 2000, 750]);
        assert_eq!(per_monitor(left, &global).max, pos2(0., 766.));
        assert_eq!(per_monitor(right, &global).min, pos2(0., 16.));
        assert_eq!(per_monitor(left, &[]), left);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn window_bounds_flips_cocoa_work_areas_about_the_primary_display() {
    use objc2_foundation::{NSPoint, NSRect, NSSize};
    let above = NSRect::new(NSPoint::new(-220., 982.), NSSize::new(1920., 1080.));
    assert_eq!(cocoa(above, 982.).min, pos2(-220., -1080.));
    let dock = NSRect::new(NSPoint::new(0., 60.), NSSize::new(1512., 894.));
    let converted = cocoa(dock, 982.);
    assert_eq!(converted.min, pos2(0., 28.));
    assert_eq!(converted.max, pos2(1512., 922.));
}
