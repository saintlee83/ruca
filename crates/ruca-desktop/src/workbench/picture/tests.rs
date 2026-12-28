use super::*;
use crate::{
    Store, Tab, configure_style, image_decode::fixtures, navigation::Navigation, tabs::Tabs,
};
use egui::{Event, Key, Modifiers, accesskit::Role};
use egui_kittest::{Harness, kittest::Queryable};
use std::{
    fs, io,
    path::PathBuf,
    time::{Duration, Instant},
};

type Window = Harness<'static, Desktop>;

fn window(root: &Path) -> io::Result<(Window, PathBuf)> {
    let dir = root.join("project");
    fs::create_dir(&dir)?;
    let store = Store::new(root.join("state"));
    store.add(&dir)?;
    let mut app = Desktop::new(store)?;
    app.sidebar_open = false;
    app.right_sidebar_open = false;
    let path = app.workspace.clone().unwrap();
    app.benches.insert(path.clone(), Tabs::default());
    let mut h = Harness::builder()
        .with_size(vec2(960., 660.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    configure_style(&h.ctx);
    h.run_steps(3);
    Ok((h, path))
}

fn wait(h: &mut Window, name: &str) {
    let until = Instant::now() + Duration::from_secs(60);
    let file = h.state().workspace.as_ref().unwrap().join(name);
    loop {
        h.step();
        if let Some(viewer) = h.state().pictures.get(&file)
            && (viewer.image.is_some() || viewer.error.is_some())
        {
            return;
        }
        assert!(Instant::now() < until, "still loading {name}");
        std::thread::yield_now();
    }
}

fn open(h: &mut Window, name: &str) {
    h.state_mut().next = Some(Navigation::File(name.into()));
    h.run_steps(2);
    wait(h, name);
    assert!(matches!(h.state().front_tab(),Some(Tab::Image(path)) if path == Path::new(name)));
    assert!(h.state().explorer.as_ref().unwrap().documents.is_empty());
}

fn canvas(h: &Window, name: &str) -> egui::Response {
    let key = id(h.state().workspace.as_ref().unwrap(), Path::new(name));
    h.ctx.read_response(key).expect("image pane")
}

fn state(h: &Window, name: &str) -> View {
    let key = canvas(h, name).id;
    h.ctx
        .data(|d| d.get_temp::<View>(key))
        .expect("decoded view")
}

fn copied(h: &Window) -> Option<&egui::ColorImage> {
    h.output()
        .platform_output
        .commands
        .iter()
        .find_map(|c| match c {
            egui::OutputCommand::CopyImage(image) => Some(image),
            _ => None,
        })
}

fn zoom(h: &mut Window, key: Key) {
    let app_zoom = h.ctx.zoom_factor();
    h.key_press_modifiers(Modifiers::COMMAND, key);
    h.run_steps(3);
    assert_eq!(
        h.ctx.zoom_factor(),
        app_zoom,
        "should only zoom the current picture"
    );
}

#[test]
fn animated_gif_and_webp_show_new_pixels_in_one_texture_and_copy_the_visible_frame()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir) = window(root.path())?;
    for (name, bytes) in [
        ("one.GIF", fixtures::gif()),
        ("two.WeBp", fixtures::webp(0, 2)),
    ] {
        let file = dir.join(name);
        fs::write(&file, bytes)?;
        open(&mut h, name);
        let first = &h.state().pictures[&file];
        assert!(first.error.is_none(), "{:?}", first.error);
        let texture = first.texture.as_ref().unwrap().id();
        let prior = first.image.as_ref().unwrap().pixels[0];
        let until = Instant::now() + Duration::from_secs(5);
        while h.state().pictures[&file].image.as_ref().unwrap().pixels[0] == prior {
            h.step();
            assert!(
                Instant::now() < until,
                "a second frame should have appeared"
            );
        }
        assert_eq!(
            h.state().pictures[&file].texture.as_ref().unwrap().id(),
            texture
        );
        h.get_by_label("Copy as PNG").click();
        h.step();
        let copy = copied(&h).expect("egui clipboard image command");
        assert_eq!(copy.size, [2, 2]);
        assert_eq!(
            copy.pixels,
            h.state().pictures[&file].image.as_ref().unwrap().pixels
        );
        assert_eq!(
            h.state().pictures.len(),
            1,
            "inactive tabs release playback"
        );
    }
    let saved = h.state().snapshot(&h.ctx);
    saved.store(h.state().store.profile_dir())?;
    drop(h);
    let restored = Desktop::new(Store::new(root.path().join("state")))?;
    assert!(matches!(restored.front_tab(), Some(Tab::Image(p)) if p == Path::new("two.WeBp")));
    assert_eq!(
        restored.benches[&dir]
            .list
            .iter()
            .filter(|tab| matches!(tab, Tab::Image(_)))
            .count(),
        2
    );
    Ok(())
}

#[test]
fn zoom_starts_at_fit_and_pan_is_per_image_and_retained_across_tab_switches() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir) = window(root.path())?;
    let bytes = fixtures::raster(image::ImageFormat::Png, 1440, 960);
    fs::write(dir.join("wide.png"), &bytes)?;
    fs::write(dir.join("other.png"), &bytes)?;
    open(&mut h, "wide.png");
    let area = canvas(&h, "wide.png").rect;
    let fit = state(&h, "wide.png").fit_scale(area, false);
    assert!(fit < 0.8);
    zoom(&mut h, Key::Equals);
    assert_eq!(state(&h, "wide.png").zoom, STEP);
    h.get_by_label("Actual Size").click();
    h.run_steps(3);
    let actual = state(&h, "wide.png");
    assert!((actual.zoom * fit - 1.).abs() < 0.001);
    let point = area.center();
    let event = |pos, pressed| Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: Modifiers::ALT,
    };
    h.input_mut()
        .events
        .extend([Event::PointerMoved(point), event(point, true)]);
    h.step();
    let moved = point + vec2(50., 25.);
    h.input_mut().events.push(Event::PointerMoved(moved));
    h.step();
    h.input_mut().events.push(event(moved, false));
    h.run_steps(2);
    let moved = state(&h, "wide.png");
    assert!(moved.center.x < actual.center.x - 35.);
    open(&mut h, "other.png");
    assert_eq!(state(&h, "other.png").zoom, 1.);
    h.get_by_role_and_label(Role::Button, "wide.png").click();
    h.run_steps(2);
    wait(&mut h, "wide.png");
    assert_eq!(state(&h, "wide.png").center, moved.center);
    zoom(&mut h, Key::Num0);
    assert_eq!(state(&h, "wide.png").zoom, 1.);
    assert_eq!(state(&h, "wide.png").center, actual.size * 0.5);
    Ok(())
}

#[test]
fn a_copy_keeps_the_colors_of_half_transparent_pixels() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir) = window(root.path())?;
    let mut png = io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(4, 3, image::Rgba([250, 100, 0, 128]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let svg = std::str::from_utf8(fixtures::SVG).unwrap();
    let svg = svg.replace(r#""red""#, r##""#fa6400" fill-opacity="0.5""##);
    for (name, bytes) in [
        ("glass.png", png.into_inner()),
        ("glass.svg", svg.into_bytes()),
    ] {
        fs::write(dir.join(name), bytes)?;
        open(&mut h, name);
        h.get_by_label("Copy as PNG").click();
        h.step();
        let copy = copied(&h).expect("a copied picture");
        // Eight bits a color cannot give back every value once it was multiplied.
        for pixel in &copy.pixels {
            for (got, was) in pixel.to_array().into_iter().zip([250, 100, 0, 128]) {
                assert!(got.abs_diff(was) <= 2, "{name}: {pixel:?}");
            }
        }
    }
    Ok(())
}

#[test]
fn failed_preview_is_read_only_until_a_successful_reload_then_context_copy_is_full_size()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir) = window(root.path())?;
    let file = dir.join("vector.SVG");
    fs::write(&file, "not an SVG")?;
    open(&mut h, "vector.SVG");
    h.get_by_label_contains("Failed to load file preview");
    assert!(h.state().pictures[&file].texture.is_none());
    fs::write(&file, fixtures::SVG)?;
    h.get_by_label("Reload").click();
    h.run_steps(2);
    wait(&mut h, "vector.SVG");
    assert_eq!(state(&h, "vector.SVG").size, vec2(4., 3.));
    let center = canvas(&h, "vector.SVG").rect.center();
    for pressed in [true, false] {
        h.input_mut().events.extend([
            Event::PointerMoved(center),
            Event::PointerButton {
                pos: center,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]);
        h.step();
    }
    h.run_steps(3);
    assert!(!zoom_key(&h.ctx, &dir, Path::new("vector.SVG"), 1.));
    h.get_by_label("Copy Image").click();
    h.step();
    let copy = copied(&h).expect("copy through the context menu");
    assert_eq!(copy.size, [4, 3]);
    assert_eq!(copy.pixels[0].to_array(), fixtures::RED);
    Ok(())
}

#[test]
fn anchored_zoom_stays_over_the_same_image_pixel_and_pan_cannot_lose_the_content() {
    let area = Rect::from_min_size(Pos2::new(120., 60.), vec2(500., 300.));
    let mut view = View::new(vec2(4000., 2400.));
    let fit = view.fit_scale(area, false);
    let point = area.center() + vec2(22., 11.);
    let pixel = (point - view.rect(area, fit).min) / fit;
    view.zoom_at(area, fit, 1. / fit, point);
    assert!(((point - view.rect(area, fit).min) - pixel).length() < 0.01);
    view.center = vec2(-1e6, 1e6);
    view.contain(area, fit);
    let rect = view.rect(area, fit);
    assert_eq!(rect.left(), area.left());
    assert_eq!(rect.bottom(), area.bottom());
}

#[test]
fn a_split_zooms_the_clicked_or_hovered_picture_without_changing_the_window() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir) = window(root.path())?;
    for file in ["left.png", "right.png"] {
        fs::write(
            dir.join(file),
            fixtures::raster(image::ImageFormat::Png, 1024, 64),
        )?;
        open(&mut h, file);
    }
    let tabs = h.state_mut().benches.get_mut(&dir).unwrap();
    tabs.move_to_group(tabs.front, true, false, false);
    h.run_steps(4);
    wait(&mut h, "left.png");
    let left = canvas(&h, "left.png").rect;
    let right = canvas(&h, "right.png").rect;
    assert!(left.right() <= right.left());
    h.get_all_by_role_and_label(Role::Button, "Fit")
        .find(|button| button.rect().center().x < right.left())
        .unwrap()
        .focus();
    h.run_steps(2);
    assert!(
        h.get_all_by_role_and_label(Role::Button, "Fit")
            .any(|b| b.is_focused())
    );
    assert!(!zoom_key(&h.ctx, &dir, Path::new("right.png"), 1.));
    let point = left.center() + vec2(12., 0.);
    for pressed in [true, false] {
        h.input_mut().events.extend([
            Event::PointerMoved(point),
            Event::PointerButton {
                pos: point,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]);
        h.step();
    }
    let actual = state(&h, "left.png");
    assert!((actual.zoom * actual.fit_scale(left, false) - 1.).abs() < 0.01);
    assert_eq!(state(&h, "right.png").zoom, 1.);
    let app_zoom = h.ctx.zoom_factor();
    h.input_mut().events.extend([
        Event::PointerMoved(right.center()),
        Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0., 48.),
            modifiers: Modifiers::CTRL,
        },
    ]);
    h.run_steps(3);
    assert_eq!(h.ctx.zoom_factor(), app_zoom);
    assert!(state(&h, "right.png").zoom > 1.);
    assert_eq!(state(&h, "left.png").zoom, actual.zoom);
    zoom(&mut h, Key::Num0);
    assert_eq!(state(&h, "left.png").zoom, 1.);
    assert!(state(&h, "right.png").zoom > 1.);
    Ok(())
}

#[test]
fn a_picture_remembered_as_a_text_file_reopens_in_the_viewer() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir) = window(root.path())?;
    fs::write(
        dir.join("old.webp"),
        fixtures::raster(image::ImageFormat::WebP, 12, 8),
    )?;
    open(&mut h, "old.webp");
    let mut saved = h.state().snapshot(&h.ctx);
    let key = dir.to_str().unwrap();
    let strip = saved.workspaces.get_mut(key).unwrap();
    let tab = strip
        .tabs
        .iter_mut()
        .find(|t| matches!(t, crate::state::SavedTab::Image(_)))
        .unwrap();
    *tab = crate::state::SavedTab::File("old.webp".into());
    saved.store(h.state().store.profile_dir())?;
    drop(h);
    let restored = Desktop::new(Store::new(root.path().join("state")))?;
    assert!(matches!(restored.front_tab(),Some(Tab::Image(name)) if name==Path::new("old.webp")));
    assert!(restored.explorer.as_ref().unwrap().documents.is_empty());
    Ok(())
}

#[test]
fn reload_preserves_the_view_only_while_dimensions_match() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir) = window(root.path())?;
    let file = dir.join("change.webp");
    fs::write(&file, fixtures::raster(image::ImageFormat::WebP, 16, 8))?;
    open(&mut h, "change.webp");
    h.get_by_label("Zoom in").click();
    h.run_steps(2);
    assert_eq!(state(&h, "change.webp").zoom, STEP);
    for width in [16, 24] {
        fs::write(&file, fixtures::raster(image::ImageFormat::WebP, width, 8))?;
        h.get_by_label("Reload").click();
        h.run_steps(2);
        wait(&mut h, "change.webp");
        let current = state(&h, "change.webp");
        assert_eq!(current.size, vec2(width as f32, 8.));
        assert_eq!(current.zoom, if width == 16 { STEP } else { 1. });
    }
    Ok(())
}

#[test]
fn zoom_shortcuts_follow_focus_from_a_picture_to_a_chat_draft_and_back() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir) = window(root.path())?;
    let name = "image.png";
    fs::write(
        dir.join(name),
        fixtures::raster(image::ImageFormat::Png, 1024, 96),
    )?;
    open(&mut h, name);
    let initial = h.state().settings.chat_appearance.clone();
    let app_zoom = h.ctx.zoom_factor();
    zoom(&mut h, Key::Equals);
    assert_eq!(state(&h, name).zoom, STEP);
    assert_eq!(h.state().settings.chat_appearance, initial);
    h.get_by_label("New tab").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "Chat").click();
    h.run_steps(3);
    let Some(Tab::Draft(draft)) = h.state().front_tab() else {
        panic!("expected a new chat draft");
    };
    let draft = *draft;
    h.get_by_role(Role::MultilineTextInput).focus();
    h.run_steps(2);
    h.input_mut().events.push(Event::Text("unsent".into()));
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Equals);
    h.run_steps(3);
    let larger = h.state().settings.chat_appearance.clone();
    assert_ne!(larger, initial);
    assert_eq!(h.ctx.zoom_factor(), app_zoom);
    h.get_by_role_and_label(Role::Button, name).click();
    h.run_steps(3);
    wait(&mut h, name);
    assert_eq!(state(&h, name).zoom, STEP);
    h.get_by_role_and_label(Role::Button, "Fit").focus();
    h.run_steps(2);
    zoom(&mut h, Key::Num0);
    assert_eq!(state(&h, name).zoom, 1.);
    assert_eq!(h.state().settings.chat_appearance, larger);
    assert_eq!(
        h.state().benches[&dir].chat_drafts[&draft].composer(),
        "unsent"
    );
    Ok(())
}

#[test]
fn zoom_keys_follow_the_picture_toolbar_by_mouse_and_keyboard() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir) = window(root.path())?;
    let name = "wide.png";
    fs::write(
        dir.join(name),
        fixtures::raster(image::ImageFormat::Png, 1600, 80),
    )?;
    open(&mut h, name);
    h.get_by_label("Actual Size").click();
    h.run_steps(2);
    assert!(state(&h, name).zoom > 1.);
    zoom(&mut h, Key::Num0);
    assert_eq!(state(&h, name).zoom, 1.);

    h.get_by_role_and_label(Role::Button, "Zoom out").focus();
    h.run_steps(2);
    h.key_press(Key::Tab);
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::Button, "Fit").is_focused());
    zoom(&mut h, Key::Equals);
    assert_eq!(state(&h, name).zoom, STEP);
    h.key_press(Key::Tab);
    h.run_steps(2);
    h.key_press(Key::Tab);
    h.run_steps(2);
    assert!(
        h.get_by_role_and_label(Role::Button, "Actual Size")
            .is_focused()
    );
    zoom(&mut h, Key::Minus);
    assert_eq!(state(&h, name).zoom, 1.);

    h.get_by_role_and_label(Role::Button, name).focus();
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::Button, name).is_focused());
    assert!(!zoom_key(&h.ctx, &dir, Path::new(name), 1.));

    h.state_mut().palette = Some(String::new());
    h.run_steps(3);
    assert!(h.state().palette.is_some());
    zoom(&mut h, Key::Plus);
    assert_eq!(state(&h, name).zoom, 1.);
    Ok(())
}

fn wait_for_svg(h: &mut Window, name: &str) -> [usize; 2] {
    let key = h.state().workspace.as_ref().unwrap().join(name);
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        h.step();
        let view = state(h, name);
        let area = canvas(h, name).rect;
        let pixels = view.rect(area, view.fit_scale(area, true)).size() * h.ctx.pixels_per_point();
        let expected = [pixels.x.round() as usize, pixels.y.round() as usize];
        let picture = &h.state().pictures[&key];
        let actual = picture.texture.as_ref().unwrap().size();
        if actual == expected {
            return actual;
        }
        assert!(
            Instant::now() < until,
            "texture {actual:?}, wanted {expected:?}"
        );
        std::thread::yield_now();
    }
}

#[test]
fn svg_fit_zoom_and_dpi_render_from_the_vector_and_copy_at_natural_size() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir) = window(root.path())?;
    let name = "icon.svg";
    fs::write(dir.join(name), br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24"><path d="M0 0 L24 24" stroke="red" stroke-width=".5"/></svg>"#)?;
    open(&mut h, name);
    let fit = wait_for_svg(&mut h, name);
    assert!(fit[0] > 240);
    let tex = h.state().pictures[&dir.join(name)]
        .texture
        .as_ref()
        .unwrap()
        .id();
    zoom(&mut h, Key::Plus);
    let enlarged = wait_for_svg(&mut h, name);
    assert!(enlarged[0] > fit[0]);
    h.get_by_label("Actual Size").click();
    h.run_steps(3);
    assert_eq!(wait_for_svg(&mut h, name), [24, 24]);
    // Move to a HiDPI screen without changing application zoom. AccessKit
    // coordinates are now physical pixels, so activate the buttons by ID.
    h.input_mut()
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap()
        .native_pixels_per_point = Some(2.);
    h.run_steps(3);
    assert_eq!(h.ctx.pixels_per_point(), 2.);
    h.get_by_label("Actual Size").click_accesskit();
    h.run_steps(3);
    assert_eq!(wait_for_svg(&mut h, name), [48, 48]);
    h.get_by_label("Fit").click_accesskit();
    h.run_steps(3);
    assert_eq!(state(&h, name).zoom, 1.);
    assert!(wait_for_svg(&mut h, name)[0] > 48);
    assert_eq!(
        h.state().pictures[&dir.join(name)]
            .texture
            .as_ref()
            .unwrap()
            .id(),
        tex
    );
    h.get_by_label("Copy as PNG").click_accesskit();
    h.step();
    let output = copied(&h).unwrap();
    assert_eq!(output.size, [24, 24]);
    assert!(output.pixels.iter().any(|p| p.r() > 0));
    Ok(())
}

#[test]
fn workspace_changes_only_invalidate_the_affected_picture_in_a_split() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir) = window(root.path())?;
    fs::write(dir.join("one.gif"), fixtures::gif())?;
    fs::write(dir.join("two.webp"), fixtures::webp(0, 2))?;
    open(&mut h, "one.gif");
    open(&mut h, "two.webp");
    let tabs = h.state_mut().benches.get_mut(&dir).unwrap();
    tabs.move_to_group(tabs.front, true, false, false);
    h.run_steps(3);
    wait(&mut h, "one.gif");
    let ctx = h.ctx.clone();
    let texture = |h: &Window, name: &str| {
        h.state().pictures[&dir.join(name)]
            .texture
            .as_ref()
            .unwrap()
            .id()
    };
    let first = texture(&h, "one.gif");
    let second = texture(&h, "two.webp");
    fs::write(dir.join("build.log"), "updated")?;
    h.state_mut().refresh_pictures(&ctx);
    h.run_steps(4);
    assert_eq!(first, texture(&h, "one.gif"));
    assert_eq!(second, texture(&h, "two.webp"));
    fs::write(
        dir.join("one.gif"),
        fixtures::raster(image::ImageFormat::Gif, 16, 5),
    )?;
    h.state_mut().refresh_pictures(&ctx);
    assert!(!h.state().pictures.contains_key(&dir.join("one.gif")));
    wait(&mut h, "one.gif");
    assert_ne!(first, texture(&h, "one.gif"));
    assert_eq!(state(&h, "one.gif").size, vec2(16., 5.));
    assert_eq!(second, texture(&h, "two.webp"));
    fs::remove_file(dir.join("two.webp"))?;
    h.state_mut().refresh_pictures(&ctx);
    wait(&mut h, "two.webp");
    assert!(h.state().pictures[&dir.join("two.webp")].error.is_some());
    fs::write(dir.join("two.webp"), fixtures::webp(0, 2))?;
    h.state_mut().refresh_pictures(&ctx);
    wait(&mut h, "two.webp");
    assert_ne!(second, texture(&h, "two.webp"));
    Ok(())
}

#[test]
fn markdown_picture_bytes_survive_unrelated_writes_and_leave_with_the_preview() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir) = window(root.path())?;
    fs::write(dir.join("one.gif"), fixtures::gif())?;
    fs::write(dir.join("two.webp"), fixtures::webp(0, 2))?;
    fs::write(dir.join("note.md"), "![a](one.gif) ![b](two.webp)")?;
    h.state_mut().previews.insert("note.md".into());
    h.state_mut().next = Some(Navigation::File("note.md".into()));
    h.run_steps(5);
    assert_eq!(h.state().md_images.len(), 2);
    let ctx = h.ctx.clone();
    let uri = |h: &Window, name: &str| {
        h.state()
            .md_images
            .keys()
            .find(|uri| uri.ends_with(name))
            .unwrap()
            .clone()
    };
    let first = uri(&h, "one.gif");
    let second = uri(&h, "two.webp");
    // Nobody may tell of a change in one, so the window looks at them.
    assert!(h.state().files_on_screen().contains(&dir.join("two.webp")));
    fs::write(dir.join("build.log"), "updated")?;
    h.state_mut().refresh_pictures(&ctx);
    assert_eq!(h.state().md_images.len(), 2);
    fs::write(dir.join("two.webp"), fixtures::webp(0, 3))?;
    h.state_mut().refresh_pictures(&ctx);
    assert!(h.state().md_images.contains_key(&first));
    assert!(!h.state().md_images.contains_key(&second));
    h.run_steps(3);
    assert_eq!(h.state().md_images.len(), 2);
    h.state_mut().previews.remove(Path::new("note.md"));
    h.run_steps(3);
    assert!(h.state().md_images.is_empty());
    assert!(ctx.try_load_bytes(&first).is_err());
    assert!(ctx.try_load_bytes(&second).is_err());
    Ok(())
}
