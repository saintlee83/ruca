use super::*;
use crate::markdown;
use egui_commonmark::CommonMarkCache;
use egui_kittest::{Harness, kittest::Queryable};

#[test]
fn diagram_pixels_include_the_labels_and_survive_a_theme_change() -> io::Result<()> {
    for code in [
        "flowchart LR\nA[Start] --> B[End]",
        "sequenceDiagram\n  A->>B: Hello",
        "pie\n\"A\": 2\n\"B\": 5",
    ] {
        let (light, size) = raster(code, false)?;
        let (dark, _) = raster(code, true)?;
        assert!(size.x > 16. && size.y > 16.);
        assert_ne!(light.data(), dark.data());
        assert!(
            light
                .pixels()
                .iter()
                .any(|p| p.red() < 100 && p.green() < 100)
        );
        assert!(light.width() <= EDGE && light.height() <= EDGE);
    }
    assert!(raster("not-a-diagram", false).is_err());
    assert!(raster(&"x".repeat(INPUT + 1), false).is_err());
    Ok(())
}

#[test]
fn source_and_drawing_switch_without_affecting_another_block() {
    let mut cache = CommonMarkCache::default();
    let text = "```Mermaid\nflowchart LR\nA --> B\n```\n\n```rust\nlet x = 4;\n```";
    let mut h = Harness::builder()
        .with_size(egui::vec2(900., 600.))
        .build_ui(move |ui| markdown::text(ui, &mut cache, text));
    crate::job::calm::settle(&mut h);
    h.get_by_label("Show source").click();
    h.run_steps(3);
    h.get_by_label("Show diagram").click();
    h.run_steps(3);
    h.get_by_label("Show source");
}

#[test]
fn find_and_bad_syntax_show_code_in_place_of_the_diagram() {
    for (body, find) in [("broken", false), ("flowchart LR\nA --> B", true)] {
        let mut cache = CommonMarkCache::default();
        let text = format!("```mermaid\n{body}\n```");
        let mut h = Harness::builder()
            .with_size(egui::vec2(900., 600.))
            .build_ui(move |ui| {
                let _ = markdown::searched(ui, &mut cache, &text, find);
            });
        crate::job::calm::settle(&mut h);
        assert!(h.query_by_label("Show source").is_none());
        assert_eq!(
            h.query_by_label_contains("Could not draw Mermaid")
                .is_some(),
            !find
        );
    }
}

#[test]
fn local_pictures_share_the_inert_renderer_and_its_size_limits() -> io::Result<()> {
    let picture = super::picture(
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="32">
       <rect x="0" y="0" width="40" height="24" fill="red"/>
       <image href="https://example.invalid/image.png" x="45" y="0" width="15" height="12"/>
    </svg>"#,
    )?
    .into_rgba8();
    assert_eq!(picture.dimensions(), (160, 64));
    assert_eq!(picture.get_pixel(5, 5).0, [255, 0, 0, 255]);
    assert_eq!(picture.get_pixel(100, 5).0, [0, 0, 0, 0]);
    for data in [
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="999999"><rect width="1" height="1"/></svg>"#.as_slice(),
        b"<!DOCTYPE svg><svg/>",
        b"<svg><filter/></svg>",
        b"invalid",
    ]{
        assert!(super::picture(data).is_err());
    }
    Ok(())
}
