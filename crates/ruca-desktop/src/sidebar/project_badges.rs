//! Project identity on grouped headers and workspace cards.

use crate::{controls, theme};
use eframe::egui::{self, Color32, Rect, Response, Sense, Ui, WidgetInfo, WidgetType, pos2, vec2};
use regex::Regex;
use std::sync::{Arc, LazyLock};
use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;

const FILLER: [&str; 18] = [
    "the", "a", "an", "of", "and", "js", "ts", "jsx", "tsx", "py", "rb", "rs", "io", "com", "org",
    "net", "dev", "git",
];

fn single(glyph: &str) -> bool {
    static LATIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{Latin}").unwrap());
    glyph
        .chars()
        .any(|ch| ('\u{ff01}'..='\u{ff60}').contains(&ch))
        || (glyph.chars().any(char::is_alphabetic) && !LATIN.is_match(glyph))
}

/// Split at separators, camel case and letter/digit boundaries. Work with
/// entire graphemes so decomposed Hangul and combining marks survive.
fn words(name: &str) -> Vec<String> {
    static VALID: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[\p{L}\p{N}][\p{L}\p{N}\p{M}\u{200c}\u{200d}]*$").unwrap());
    let normalized: String = name.nfc().collect();
    let mut words = vec![];
    let mut previous: Option<char> = None;
    for glyph in normalized.graphemes(true) {
        if glyph.encode_utf16().count() > 16 || !VALID.is_match(glyph) {
            previous = None;
            continue;
        }
        let c = glyph.chars().next().expect("a grapheme is not empty");
        if previous.is_none_or(|p| {
            (p.is_lowercase() && c.is_uppercase()) || p.is_numeric() != c.is_numeric()
        }) {
            words.push(String::new());
        }
        words.last_mut().unwrap().push_str(glyph);
        previous = Some(c);
    }
    let filler = |word: &String| FILLER.contains(&word.to_lowercase().as_str());
    if words.iter().any(|w| !filler(w)) {
        words.retain(|w| !filler(w));
    }
    words
        .into_iter()
        .map(|word| word.to_uppercase().nfc().collect())
        .collect()
}

pub(super) fn monogram(name: &str, taken: &[String]) -> String {
    let words = words(name);
    let Some((first, rest)) = words.split_first() else {
        return "?".into();
    };
    let mut chars = first.graphemes(true);
    let lead = chars.next().expect("words contain at least one grapheme");
    // For these scripts the first glyph is the mark, even on a collision.
    // The project color distinguishes repeated marks.
    if single(lead) {
        return lead.into();
    }
    let later: Vec<_> = chars.collect();
    let consonant =
        |glyph: &&str| glyph.chars().any(char::is_alphabetic) && !"AEIOUY".contains(*glyph);
    let pair = |a: &str, b: Option<&str>| match b {
        Some(b) if single(a) || single(b) => None,
        Some(b) => Some(format!("{a}{b}")),
        None => Some(a.to_owned()),
    };
    let candidates = rest
        .iter()
        .filter_map(|word| pair(lead, word.graphemes(true).next()))
        .chain(pair(lead, later.first().copied()))
        .chain(
            later
                .iter()
                .copied()
                .filter(consonant)
                .filter_map(|glyph| pair(lead, Some(glyph))),
        )
        .chain(later.iter().filter_map(|glyph| pair(lead, Some(glyph))))
        .chain(rest.iter().filter_map(|word| {
            let mut glyphs = word.graphemes(true);
            pair(glyphs.next()?, glyphs.next())
        }))
        .chain([lead.to_owned()]);
    let mut fallback = None;
    for candidate in candidates {
        if !taken.iter().any(|used| {
            used == &candidate
                || used.eq_ignore_ascii_case(&candidate)
                || (!used.is_ascii() && used.to_uppercase() == candidate)
        }) {
            return candidate;
        }
        fallback.get_or_insert(candidate);
    }
    fallback.unwrap_or_else(|| lead.to_owned())
}

/// Use the actual selected font, including CJK fallbacks, to fit wide pairs.
fn letters_for(ui: &Ui, letters: &str, ink: Color32, side: f32) -> Arc<egui::Galley> {
    let height = if letters.graphemes(true).count() > 1 {
        0.8
    } else {
        0.72
    };
    let mut size = side * height;
    let measure = |size| controls::truncated(ui, letters, theme::sans(size), ink, f32::INFINITY);
    let mut laid = measure(size);
    // A second adjustment can be needed when metrics round to whole pixels.
    for _ in 0..3 {
        let ratio = (side * 0.8 / laid.size().x).min(side / laid.size().y);
        if ratio >= 1.0 {
            break;
        }
        size = (size * ratio - 0.25).max(1.0);
        laid = measure(size);
    }
    laid
}

pub(crate) fn mark(ui: &Ui, rect: Rect, letters: &str, color: Color32) {
    let dark = ui.visuals().dark_mode;
    let toward = if dark { Color32::WHITE } else { Color32::BLACK };
    let surface = if dark {
        Color32::from_gray(53)
    } else {
        Color32::from_gray(234)
    };
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect_filled(rect, 4, theme::mix(color, 0.2, surface));
    let ink = theme::mix(toward, 0.6, color);
    let text = letters_for(ui, letters, ink, rect.width().min(rect.height()));
    painter.galley(rect.center() - text.size() / 2.0, text, ink);
}

/// The mark and name are separate controls above the draggable card.
pub(crate) fn icon(
    ui: &Ui,
    card: &Response,
    rect: Rect,
    project: &str,
    badge: &(String, Color32),
    custom: Option<&super::marks::Mark>,
) -> bool {
    super::marks::Mark::paint(ui, rect, badge, custom);
    let hit = ui.interact(rect, card.id.with("project-icon"), Sense::click());
    hit.widget_info(|| {
        WidgetInfo::labeled(
            WidgetType::Button,
            true,
            format!("Project icon · {project}"),
        )
    });
    hit.on_hover_text(project).clicked()
}

const PAD: f32 = 5.0;

/// Fit to the name. When a branch shares this row it keeps at least 45% of
/// the space before the gap, even if the project name is exceptionally long.
fn layout_name(
    ui: &Ui,
    name: &str,
    row: Rect,
    branch: bool,
    ink: Color32,
) -> Option<(Rect, Arc<egui::Galley>)> {
    let limit = row.width() * if branch { 0.55 } else { 1.0 };
    if name.is_empty() || limit < 2.0 * PAD + 10.0 {
        return None;
    }
    let text = controls::truncated(ui, name, theme::sans(11.0), ink, limit - 2.0 * PAD);
    let rect = Rect::from_min_size(
        pos2(row.left(), row.center().y - 8.0),
        vec2((text.size().x + 2.0 * PAD).min(limit), 16.0),
    );
    Some((rect, text))
}

pub(crate) fn metadata(
    ui: &Ui,
    card: &Response,
    row: Rect,
    project: Option<&str>,
    branch: Option<&str>,
) -> bool {
    let p = theme::palette(ui.ctx());
    let mut left = row.left();
    let mut clicked = false;
    if let Some(name) = project
        && let Some((rect, text)) = layout_name(ui, name, row, branch.is_some(), p.muted_foreground)
    {
        let hit = ui.interact(rect, card.id.with("project-name"), Sense::click());
        hit.widget_info(|| {
            WidgetInfo::labeled(WidgetType::Button, true, format!("Project name · {name}"))
        });
        let fill = if hit.hovered() || hit.has_focus() {
            0.10
        } else {
            0.055
        };
        ui.painter().rect_filled(rect, 4, p.wash(fill));
        ui.painter().with_clip_rect(rect).galley(
            pos2(rect.left() + PAD, rect.center().y - text.size().y / 2.0),
            text,
            p.muted_foreground,
        );
        left = rect.right() + 6.0;
        clicked = hit.on_hover_text(name).clicked();
    }
    if let Some(branch) = branch
        && row.right() > left
    {
        let rect = row.with_min_x(left);
        controls::text(
            ui,
            rect.left_center(),
            rect.width(),
            branch,
            theme::sans(12.0),
            p.muted_foreground,
        );
        ui.interact(rect, card.id.with("branch-label"), Sense::hover())
            .on_hover_text(branch);
    }
    clicked
}

pub(crate) fn visible(project: &ruca_workspace::Project, hidden: &[String]) -> bool {
    !hidden
        .iter()
        .any(|path| std::path::Path::new(path) == project.path)
}

/// Count distinct projects before the board's text filter, so entering a
/// search never makes badges jump in or out of the surviving rows.
pub(crate) fn multiple(projects: &[ruca_workspace::Project], hidden: &[String]) -> bool {
    let mut visible = projects.iter().filter(|project| visible(project, hidden));
    let Some(first) = visible.next() else {
        return false;
    };
    visible.any(|project| project.path != first.path)
}

pub(crate) fn options(
    ui: &mut Ui,
    settings: &mut crate::state::Settings,
    multiple: bool,
    toggle: super::display::Toggle,
) {
    toggle(ui, &mut settings.card_project_icon, "Project icon")
        .on_hover_text("Show project marks on shared lists and the workspace board.");
    if multiple && !settings.compact_cards {
        toggle(ui, &mut settings.card_project_name, "Project name")
            .on_hover_text("Show project names on shared lists and the workspace board.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruca_workspace::{Project, ProjectKind};

    #[test]
    fn a_single_non_latin_or_full_width_grapheme_survives_collisions_and_normalization() {
        for (name, expected) in [
            ("한글 프로젝트", "한"),
            ("프로젝트 문서", "프"),
            ("東京", "東"),
            ("データ処理", "デ"),
            ("数据分析", "数"),
            ("проект", "П"),
            ("भुगतान-सेवा", "भु"),
            ("क्षेत्र-सेवा", "क्षे"),
            ("ผู้ใช้งาน", "ผู้"),
            ("شُكرًا", "شُ"),
            ("ＡＢＣツール", "Ａ"),
            ("ａｂｃ", "Ａ"),
            ("１２３-app", "１"),
        ] {
            assert_eq!(monogram(name, &[]), expected, "{name}");
            assert_eq!(
                monogram(&name.nfd().collect::<String>(), &[expected.to_owned()]),
                expected,
                "{name} in NFD"
            );
        }
        for (name, expected) in [
            ("orca-東京", "OR"),
            ("orca-ＡＢＣ", "OR"),
            ("résumé-builder", "RB"),
            ("the-platform", "PL"),
            ("myApp2", "MA"),
            ("web3", "W3"),
            ("next.js", "NE"),
            ("X", "X"),
        ] {
            assert_eq!(monogram(&name.nfd().collect::<String>(), &[]), expected);
        }
        assert_eq!(monogram("orca", &["or".into(), "OC".into()]), "OA");
        assert_eq!(monogram("orca-internal", &["oi".into()]), "OR");
    }

    #[test]
    fn shuffled_projects_keep_their_color_and_hidden_projects_do_not_trigger_names() {
        let a = Project {
            path: "a".into(),
            name: "프로젝트".into(),
            kind: ProjectKind::Folder,
        };
        let b = Project {
            path: "b".into(),
            name: "프론트".into(),
            kind: ProjectKind::Folder,
        };
        let projects = [a.clone(), b.clone()];
        let marks = crate::sidebar::project_marks(&projects);
        assert_eq!(marks[0].0, "프");
        assert_eq!(marks[0].0, marks[1].0);
        assert_ne!(marks[0].1, marks[1].1);
        assert_eq!(
            crate::sidebar::project_marks(&[b, a.clone()]),
            [marks[1].clone(), marks[0].clone()]
        );
        assert!(multiple(&projects, &[]));
        assert!(!multiple(&projects, &["a".to_owned()]));
        assert!(!multiple(&[a.clone(), a], &[]));
    }

    #[test]
    fn measured_marks_and_names_fit_the_available_space() {
        let ctx = egui::Context::default();
        crate::configure_style(&ctx);
        for scale in [1.0, 1.25, 2.0] {
            ctx.set_pixels_per_point(scale);
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let ink = Color32::WHITE;
                    for mark in ["한", "東", "Ａ", "WW", "MW", "OR", "OI", "W", "क्षे"] {
                        let size = letters_for(ui, mark, ink, 16.0).size();
                        assert!(size.x <= 13.0 && size.y <= 16.0, "{mark} was {size:?}");
                    }
                    for width in [74.0, 125.0, 204.0] {
                        let row = Rect::from_min_size(pos2(10.0, 10.0), vec2(width, 16.0));
                        let long =
                            "프로젝트와 긴 제목이 들어간 저장소 · long project name".repeat(3);
                        let (next_to_branch, drawn) =
                            layout_name(ui, &long, row, true, ink).unwrap();
                        let (alone, full) = layout_name(ui, &long, row, false, ink).unwrap();
                        assert!(drawn.elided && full.elided);
                        assert!(row.contains_rect(next_to_branch) && row.contains_rect(alone));
                        assert!(next_to_branch.width() <= width * 0.55 + 0.01);
                        assert!(alone.width() > next_to_branch.width());
                        let (short, s) = layout_name(ui, "UI", row, true, ink).unwrap();
                        assert!((short.width() - s.size().x - 2.0 * PAD).abs() < 0.01);
                        assert!(!s.elided);
                    }
                });
            });
        }
    }
}
