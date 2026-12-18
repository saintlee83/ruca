use super::*;
use crate::egui::{ViewportInfo, pos2};

fn frame() -> Frame {
    Frame {
        minimum: vec2(760., 480.),
        maximum: None,
        initial: vec2(1280., 800.),
        extra: Vec2::ZERO,
        inset: Vec2::ZERO,
    }
}

fn screen(x: f32, y: f32, w: f32, h: f32, scale: f32) -> Screen {
    let bounds = Rect::from_min_size(pos2(x, y), vec2(w, h));
    Screen::new(bounds, bounds, scale).unwrap()
}

fn saved(x: f32, y: f32) -> WindowState {
    WindowState {
        position: Some([x, y]),
        size: Some([1100., 700.]),
        display: Some([1512., 982.]),
        ..WindowState::default()
    }
}

#[test]
fn defaults_and_initial_constraints_survive_even_an_invalid_profile() {
    let builder = egui::ViewportBuilder::default()
        .with_app_id(APP_ID)
        .with_inner_size(frame().initial)
        .with_min_inner_size(frame().minimum);
    let mut options = eframe::NativeOptions {
        viewport: builder,
        ..Default::default()
    };
    install(&mut options, WindowState::default());
    assert!(options.window_builder.is_none());
    assert_eq!(options.viewport.inner_size, Some(frame().initial));
    options.window_builder = Some(Box::new(|v| v.with_max_inner_size([1600., 1100.])));
    let state = WindowState {
        maximized: true,
        fullscreen: true,
        ..saved(100_000., -1024.)
    };
    install(&mut options, state);
    let native = options.window_builder.take().unwrap()(options.viewport);
    assert_eq!(native.inner_size, Some(frame().initial));
    assert_eq!(native.min_inner_size, Some(frame().minimum));
    assert_eq!(native.max_inner_size, Some(vec2(1600., 1100.)));
    let wide = WindowState {
        size: Some([2300., 1200.]),
        ..saved(0., 0.)
    };
    let clamped = Frame::for_builder(&native).placement(
        wide,
        Coordinates::Pixels,
        &[screen(0., 0., 2880., 1440., 1.)],
    );
    assert_eq!(clamped.size, vec2(1600., 1100.));
    // All native bounds and maximize requests wait until the hidden
    // window exists. Fullscreen still waits for the application's frame.
    assert_eq!(
        (native.position, native.maximized, native.fullscreen),
        (None, None, None)
    );
}

#[test]
fn any_current_display_can_restore_the_saved_window_including_negative_origins() {
    let primary = screen(0., 0., 1512., 982., 1.);
    let left = screen(-1920., -150., 1920., 1080., 1.);
    let above = screen(200., -1440., 2560., 1440., 1.);
    for (x, y) in [(-1650., -80.), (540., -1200.), (50., 50.)] {
        let placement =
            frame().placement(saved(x, y), Coordinates::Pixels, &[primary, left, above]);
        assert_eq!(placement.position, Some((pos2(x, y), 1.)));
        assert_eq!(placement.size, vec2(1100., 700.));
    }
    // Do not assign the old display's dimensions to the new desktop.
    let gone = WindowState {
        display: Some([5120., 2160.]),
        size: Some([3000., 1800.]),
        ..saved(2000., 200.)
    };
    let live = screen(0., 0., 1280., 720., 1.);
    let placement = frame().placement(gone, Coordinates::Pixels, &[live]);
    assert_eq!(placement.position, None);
    assert_eq!(placement.size, vec2(1280., 720.));
    let none = frame().placement(gone, Coordinates::Pixels, &[]);
    assert_eq!(
        none,
        Placement {
            position: None,
            size: frame().initial
        }
    );
}

#[test]
fn the_minimum_size_keeps_a_visible_position_on_a_secondary_display() {
    let displays = [
        screen(0., 0., 1512., 982., 1.),
        screen(-1920., 0., 1920., 1080., 1.),
    ];
    for size in [[760., 600.], [800., 480.], [760., 480.]] {
        let state = WindowState {
            size: Some(size),
            ..saved(-960., 75.)
        };
        for coords in [Coordinates::Pixels, Coordinates::Points] {
            let place = frame().placement(state, coords, &displays);
            assert_eq!(place.position, Some((pos2(-960., 75.), 1.)));
            assert_eq!(place.size, Vec2::from(size));
            assert!(
                frame()
                    .placement(state, coords, &displays[..1])
                    .position
                    .is_none()
            );
        }
    }
}

#[test]
fn at_least_half_the_minimum_must_overlap_one_work_area_on_both_axes() {
    let live = screen(0., 0., 1512., 982., 1.);
    for ((x, y), trusted) in [
        ((1132., 742.), true),
        ((1133., 742.), false),
        ((1132., 743.), false),
        ((-720., 0.), true),
        ((-721., 0.), false),
        ((200., -500.), false),
        ((1100., 100.), true),
        ((1200., 100.), false),
        ((-750., 100.), false),
        ((200., 800.), false),
    ] {
        let at = frame().placement(saved(x, y), Coordinates::Pixels, &[live]);
        assert_eq!(at.position.is_some(), trusted, "{x}, {y}");
    }
    // Disjoint displays cannot contribute one axis apiece.
    let gap = [
        screen(0., 0., 1000., 800., 1.),
        screen(1600., 0., 1000., 800., 1.),
    ];
    assert_eq!(
        frame()
            .placement(saved(750., 10.), Coordinates::Pixels, &gap)
            .position,
        None
    );
}

#[test]
fn taskbars_and_window_decorations_do_not_count_towards_usable_size() {
    let bounds = screen(0., 0., 1920., 1080., 1.).bounds;
    let work = Rect::from_min_max(pos2(80., 30.), pos2(1920., 1030.));
    let live = Screen::new(bounds, work, 1.).unwrap();
    for corner in [(-700., 100.), (200., 800.)] {
        assert!(
            frame()
                .placement(saved(corner.0, corner.1), Coordinates::Pixels, &[live])
                .position
                .is_none()
        );
    }
    let frame = Frame {
        extra: vec2(18., 45.),
        ..frame()
    };
    let huge = WindowState {
        size: Some([3000., 2000.]),
        ..saved(80., 30.)
    };
    let fit = frame.placement(huge, Coordinates::Pixels, &[live]);
    assert_eq!(fit.size, vec2(1822., 955.));
    assert_eq!(fit.position, Some((work.min, 1.)));
    let odd = WindowState {
        size: Some([5000., 100.]),
        ..huge
    };
    let clamped = frame.placement(odd, Coordinates::Pixels, &[live]);
    assert_eq!(clamped.size, vec2(1822., 480.));
    assert_eq!(clamped.position, None);
}

#[test]
fn saving_zoom_and_mixed_dpi_keeps_the_physical_origin_and_logical_size_separate() {
    let primary = screen(0., 0., 1920., 1080., 1.);
    let retina = screen(1920., 0., 3840., 2160., 2.);
    // At 125% UI zoom and 200% native DPI this is a 2200x1400-pixel
    // window whose upper left is at physical (2400, 200).
    let rect = Rect::from_min_size(pos2(960., 80.), vec2(880., 560.));
    let viewport = ViewportInfo {
        inner_rect: Some(rect),
        outer_rect: Some(rect),
        native_pixels_per_point: Some(2.),
        monitor_size: Some(vec2(1536., 864.)),
        ..Default::default()
    };
    let state = WindowState::default().seen(&viewport, 1.25, None);
    assert_eq!(state.position, Some([1200., 100.]));
    assert_eq!(state.size, Some([1100., 700.]));
    assert_eq!(state.native_scale, Some(2.));
    let result = frame().placement(state, Coordinates::Pixels, &[primary, retina]);
    assert_eq!(result.position, Some((pos2(2400., 200.), 2.)));
    assert_eq!(result.size, vec2(1100., 700.));
    let rescaled = screen(1920., 0., 3840., 2160., 1.5);
    let moved = frame().placement(state, Coordinates::Pixels, &[primary, rescaled]);
    assert_eq!(moved.position, Some((pos2(2400., 200.), 1.5)));
    assert_eq!(moved.size, result.size);
    // The stored x value alone also looks valid on the 100% primary.
    assert_eq!(
        frame()
            .placement(state, Coordinates::Pixels, &[primary])
            .position,
        None
    );
}

#[test]
fn legacy_sizes_are_hints_only_and_a_connected_larger_monitor_is_not_capped() {
    let json = r#"{"position":[1200,100],"size":[1000,600],"display":[1600,900]}"#;
    let old: WindowState = serde_json::from_str(json).unwrap();
    assert!(old.native_scale.is_none());
    let screens = [
        screen(0., 0., 2300., 1200., 1.),
        screen(2300., 0., 3200., 1800., 2.),
    ];
    assert_eq!(
        frame()
            .placement(old, Coordinates::Pixels, &screens)
            .position,
        Some((pos2(2400., 200.), 2.))
    );
    let large = WindowState {
        size: Some([2100., 990.]),
        display: Some([800., 600.]),
        ..saved(50., 40.)
    };
    assert_eq!(
        frame().placement(large, Coordinates::Pixels, &screens).size,
        vec2(2100., 990.)
    );
}

#[test]
fn cocoa_positions_are_points_even_when_backing_scale_changes() {
    let current = [
        screen(0., 0., 1512., 982., 1.),
        screen(-1920., -80., 1920., 1080., 1.),
    ];
    let state = WindowState {
        native_scale: Some(2.),
        maximized: true,
        fullscreen: true,
        ..saved(-1800., 28.)
    };
    let decorations = Frame {
        extra: vec2(0., 28.),
        inset: vec2(0., 28.),
        ..frame()
    };
    let placement = decorations.placement(state, Coordinates::Points, &current);
    assert_eq!(placement.position, Some((pos2(-1800., 0.), 1.)));
    assert_eq!(placement.size, vec2(1100., 700.));
    let full = ViewportInfo {
        fullscreen: Some(true),
        maximized: Some(true),
        native_pixels_per_point: Some(1.),
        ..Default::default()
    };
    let preserved = state.seen(&full, 1., None);
    assert_eq!(preserved, state);
    assert_eq!(
        decorations
            .placement(preserved, Coordinates::Points, &current[..1])
            .position,
        None
    );
}

#[test]
fn wayland_saves_and_restores_only_normal_surface_size() {
    let mut info = ViewportInfo {
        native_pixels_per_point: Some(1.5),
        ..Default::default()
    };
    let state = saved(200., 100.).seen(&info, 1.25, Some(vec2(880., 560.)));
    assert_eq!(state.size, Some([1100., 700.]));
    assert_eq!(state.position, None);
    assert_eq!(state.display, None);
    // A previous X11 placement must not escape onto the Wayland backend.
    let small = screen(-100., 0., 1500., 900., 1.5);
    for previous in [state, saved(200., 100.)] {
        let place = frame().placement(previous, Coordinates::SizeOnly, &[small]);
        assert_eq!(
            place,
            Placement {
                size: vec2(1000., 600.),
                position: None
            }
        );
    }
    info.maximized = Some(true);
    let maximized = state.seen(&info, 1., Some(vec2(2000., 1200.)));
    assert!(maximized.maximized);
    assert_eq!(maximized.size, state.size);
    info.minimized = Some(true);
    info.maximized = Some(false);
    assert_eq!(maximized.seen(&info, 1., Some(Vec2::ZERO)), maximized);
}

#[test]
fn nonfinite_or_partial_bounds_are_never_given_to_the_os() {
    let live = screen(0., 0., 1920., 1080., 1.);
    let valid = saved(100., 50.);
    for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX] {
        for state in [
            WindowState {
                position: Some([value, 50.]),
                ..valid
            },
            WindowState {
                size: Some([value, 700.]),
                ..valid
            },
            WindowState {
                native_scale: Some(value),
                ..valid
            },
        ] {
            let place = frame().placement(state, Coordinates::Pixels, &[live]);
            assert_eq!(place.position, None);
            assert!(place.size.is_finite() && place.size.x >= 760. && place.size.y >= 480.);
        }
    }
    for state in [
        WindowState {
            size: None,
            ..valid
        },
        WindowState {
            size: Some([-1., 10.]),
            ..valid
        },
        WindowState {
            position: None,
            ..valid
        },
        WindowState {
            size: Some([759., 600.]),
            ..valid
        },
        WindowState {
            size: Some([900., 479.]),
            ..valid
        },
        WindowState {
            native_scale: Some(0.),
            ..valid
        },
    ] {
        assert_eq!(
            frame()
                .placement(state, Coordinates::Pixels, &[live])
                .position,
            None
        );
    }
    assert!(Screen::new(live.bounds, Rect::NOTHING, 1.).is_none());
    assert!(Screen::new(live.bounds, live.work, 0.).is_none());
    assert!(Screen::new(live.bounds, live.work, f32::NAN).is_none());
    assert_eq!(
        valid.seen(
            &ViewportInfo::default(),
            f32::INFINITY,
            Some(vec2(1100., 700.))
        ),
        valid
    );
}

#[test]
fn overflowing_window_values_do_not_break_the_rest_of_an_old_profile() -> std::io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let profile = tmp.path().join("desktop.json");
    std::fs::write(
        &profile,
        r#"{"sidebar_hidden":true,"window":{"position":[1e100,100],"size":[1000,1e100],"display":[1e100,600],"native_scale":1e100,"maximized":true,"fullscreen":true}}"#,
    )?;
    let (restored, locked) = crate::state::Saved::load(tmp.path());
    assert!(!locked && restored.sidebar_hidden);
    assert_eq!(
        restored.window,
        WindowState {
            maximized: true,
            fullscreen: true,
            ..Default::default()
        }
    );
    restored.store(tmp.path())?;
    let (again, locked) = crate::state::Saved::load(tmp.path());
    assert!(!locked);
    assert_eq!(again.window, restored.window);
    Ok(())
}
