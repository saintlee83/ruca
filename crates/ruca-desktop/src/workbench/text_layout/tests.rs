use super::*;
use egui::{CentralPanel, Pos2, ScrollArea, TextEdit};

/// The usual fonts, but the editor's draws a V closer to an A before it.
fn kerning() -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    let mut hack = fonts.font_data["Hack"].font.to_vec();
    // One pair of glyphs in a table that takes the place of the font's empty signature.
    let [a, v] = [1425, 102];
    let table = [0, 1, 0, 20, 1, 1, 6, 0, 0, a, v, -600_i16];
    let table: Vec<u8> = table.iter().flat_map(|n| n.to_be_bytes()).collect();
    let entry = hack.windows(4).position(|tag| tag == b"DSIG").unwrap();
    let place = [hack.len(), table.len()].map(|n| (n as u32).to_be_bytes());
    hack[entry..entry + 4].copy_from_slice(b"kern");
    hack[entry + 8..entry + 16].copy_from_slice(&place.concat());
    hack.extend(table);
    let hack = egui::FontData::from_owned(hack);
    fonts.font_data.insert("Hack".into(), hack.into());
    fonts
}

/// Runs `draw` in a window of its own, at a scale that puts rows between points.
fn in_window(scale: f32, draw: impl FnMut(&Ui)) {
    let ctx = Context::default();
    ctx.set_fonts(kerning());
    ctx.set_pixels_per_point(scale);
    // The scale holds from the second pass on.
    let _ = ctx.run(Default::default(), |_| {});
    let mut draw = draw;
    let _ = ctx.run(Default::default(), |ctx| {
        CentralPanel::default().show(ctx, |ui| draw(ui));
    });
}

/// What egui makes of the whole text.
fn egui_s(ui: &Ui, text: &str, wrap: f32) -> Arc<Galley> {
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    ui.fonts(|fonts| fonts.layout(text.to_owned(), font, Color32::GRAY, wrap))
}

#[track_caller]
fn assert_same(layout: &Layout, ui: &Ui, text: &str, wrap: f32) {
    let whole = egui_s(ui, text, wrap);
    assert_eq!(layout.text(), text);
    assert_eq!(layout.galley.rect, whole.rect, "{text:?}");
    assert_eq!(layout.galley.rows.len(), whole.rows.len(), "{text:?}");
    let mut at = Place {
        byte: 0,
        char: 0,
        line: 1,
    };
    for (index, (row, other)) in layout.galley.rows.iter().zip(&whole.rows).enumerate() {
        assert_eq!(row.pos, other.pos, "row {index} of {text:?}");
        assert_eq!(row.size, other.size);
        assert_eq!(row.ends_with_newline, other.ends_with_newline);
        assert_eq!(row.glyphs, other.glyphs);
        assert!(row.visuals.mesh.is_empty());
        assert_eq!(layout.start(index), at, "row {index} of {text:?}");
        let newline = usize::from(row.ends_with_newline);
        if row.ends_with_newline || index + 1 == whole.rows.len() {
            assert_eq!(layout.last_row(at.line), index);
        }
        at.byte += row.text().len() + newline;
        at.char += row.text().chars().count() + newline;
        at.line += newline;
    }
    assert_eq!(layout.end(), at);
    assert_eq!(at.byte, text.len());
    let ends = text.char_indices().map(|(byte, _)| byte);
    for (char, byte) in ends.chain([text.len()]).enumerate() {
        let line = text[..byte].matches('\n').count() + 1;
        assert_eq!(layout.place(char), Place { byte, char, line });
    }
}

#[test]
fn an_edited_layout_is_the_one_egui_makes_of_the_whole_text() {
    let texts = [
        "",
        "\n",
        "one",
        "one\ntwo\n",
        "VA\nVA\nAV\n",
        "\tfn 이름() {\r\n\r\n    \"😀 é\"\r\n}\r\n\r\nlast",
        "same\nsame\n\nsame\na long line that has to be wrapped at a narrow width 한글 문장\nsame\n",
    ];
    let parts = [
        "",
        "x",
        "\n",
        "\n\n",
        "same\n",
        "한\n글",
        "\r\n",
        "a b c d e f g h i j k l m n o p",
    ];
    for (scale, wrap) in [(1., f32::INFINITY), (1.5, 90.4), (2., 120.)] {
        in_window(scale, |ui| {
            for text in texts {
                let old = Layout::of(ui, None, text, wrap);
                assert_same(&old, ui, text, wrap);
                for width in [60., 90., 91., 200.] {
                    let other = Layout::of(ui, Some(&old), text, width);
                    assert_same(&other, ui, text, width);
                }
                let ends: Vec<_> = text.char_indices().map(|(at, _)| at).collect();
                let ends: Vec<_> = ends.into_iter().chain([text.len()]).collect();
                // At every place, for nothing, one character and a few of them.
                for (index, &from) in ends.iter().enumerate() {
                    for to in [index, index + 1, index + 7] {
                        let to = ends.get(to).copied().unwrap_or(text.len());
                        for part in parts {
                            let new = [&text[..from], part, &text[to..]].concat();
                            assert_same(&Layout::of(ui, Some(&old), &new, wrap), ui, &new, wrap);
                        }
                    }
                }
            }
        });
    }
}

/// The same edits in every run: of one place or several, of lines that move and lines that are
/// equal, while the width, the scale and the size of the font change.
#[test]
fn a_long_row_of_edits_leaves_the_layout_egui_makes_of_the_text() {
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut pick = |count: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % count as u64) as usize
    };
    let parts = [
        "\n",
        "\n",
        "\r\n",
        "\r",
        "\t",
        " ",
        "A",
        "V",
        "same\n",
        "VA\n",
        "a-b.c_d",
        "한글 ",
        "日本語、",
        "e\u{301}",
        "👩\u{200d}👧",
        "🇰🇷",
        "שלום",
        "supercalifragilistic",
    ];
    let ctx = Context::default();
    ctx.set_fonts(kerning());
    let (mut text, mut wrap) = (String::new(), f32::INFINITY);
    let mut layout = None::<Layout>;
    for _ in 0..150 {
        if pick(4) == 0 {
            ctx.set_pixels_per_point([1., 1.25, 1.5, 2.][pick(4)]);
        }
        if pick(4) == 0 {
            let font = egui::FontId::monospace([11., 12.5, 14.][pick(3)]);
            ctx.style_mut(|style| {
                style.text_styles.insert(egui::TextStyle::Monospace, font);
            });
        }
        let _ = ctx.run(Default::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                for _ in 0..8 {
                    if pick(6) == 0 {
                        wrap = [f32::INFINITY, 40., 90.4, 90.6, 200.][pick(5)];
                    }
                    for _ in 0..=pick(3) {
                        let chars: Vec<_> = text.char_indices().map(|(at, _)| at).collect();
                        let place = |index: usize| *chars.get(index).unwrap_or(&text.len());
                        let from = pick(chars.len() + 1);
                        // Longer cuts keep the text from growing without an end.
                        let cut = pick(1 + chars.len() / 20) * pick(3);
                        let range = place(from)..place(from + cut);
                        let new = if pick(5) == 0 {
                            // Part of the text itself, as when lines are moved or doubled.
                            let from = pick(chars.len() + 1);
                            text[place(from)..place(from + pick(30))].to_owned()
                        } else {
                            (0..pick(4)).map(|_| parts[pick(parts.len())]).collect()
                        };
                        text.replace_range(range, &new);
                    }
                    let now = Layout::of(ui, layout.as_ref(), &text, wrap);
                    assert_same(&now, ui, &text, wrap);
                    layout = Some(now);
                }
            });
        });
    }
}

#[test]
fn byte_positions_are_local_to_each_row_and_clamp_at_the_end() {
    let text = format!("한글🙂\n{}\n끝🙂", "abc123".repeat(8_192));
    let prefix = "한글🙂\n".len();
    in_window(1., |ui| {
        for width in [f32::INFINITY, 537.] {
            let layout = Layout::of(ui, None, &text, width);
            for offset in [0, 1, 12_345, 49_151, 49_152] {
                let at = layout.place(4 + offset);
                assert_eq!(at.byte, prefix + offset);
                assert_eq!(at.line, 2);
            }
            let emoji = text.chars().count() - 1;
            assert_eq!(&text[layout.place(emoji).byte..], "🙂");
            assert_eq!(layout.place(emoji + 1), layout.end());
            assert_eq!(layout.place(usize::MAX), layout.end());
        }
    });
}

#[test]
fn offsets_follow_long_unicode_rows_across_changes_and_wrapping() {
    let line = "가🙂x쥐".repeat(STEP);
    let other = format!("{}🙂", "a".repeat(STEP - 1)).repeat(4);
    let edited = line.replacen('가', "a", 1);
    let a = format!("one\n{line}\n{other}\nlast");
    let b = format!("바뀐\n두 줄\n{other}\n{line}\nlast");
    let c = format!("바뀐\n두 줄\n{edited}\n{}\n{other}", "z".repeat(3 * STEP));
    in_window(1., |ui| {
        let mut previous = None;
        for (text, width) in [
            (&a, f32::INFINITY),
            (&b, f32::INFINITY),
            (&c, f32::INFINITY),
            (&c, 430.),
            (&b, f32::INFINITY),
        ] {
            let layout = Layout::of(ui, previous.as_ref(), text, width);
            let mut line = 1;
            for (at, (byte, ch)) in text.char_indices().enumerate() {
                if matches!(at % STEP, 0..=16) || ch == '\n' || at % STEP >= STEP - 16 {
                    assert_eq!(
                        layout.place(at),
                        Place {
                            char: at,
                            byte,
                            line
                        }
                    );
                }
                line += usize::from(ch == '\n');
            }
            assert_eq!(layout.place(text.chars().count()), layout.end());
            if width.is_finite() {
                assert!(layout.offsets.is_empty());
            } else {
                assert_eq!(layout.offsets.len(), 2);
            }
            previous = Some(layout);
        }
    });
}

#[test]
fn an_edit_lays_out_no_other_line_again() {
    in_window(1., |ui| {
        let text = "one\n    two\nthree\nfour\ntwo\n".repeat(2 * PART / 24);
        let old = Layout::of(ui, None, &text, f32::INFINITY);
        // Parts of a long text join as if it had been laid out at once.
        assert_same_rows(&old, &egui_s(ui, &text, f32::INFINITY));
        let same = Layout::of(ui, Some(&old), &text, f32::INFINITY);
        assert!(Arc::ptr_eq(&old.galley, &same.galley));

        // The rows of a layout made from it that are not its own.
        let fresh = |new: &str, wrap: f32| {
            let new = Layout::of(ui, Some(&old), new, wrap);
            assert_same_rows(&new, &egui_s(ui, new.text(), wrap));
            let own = old.galley.rows.iter().map(|row| Arc::as_ptr(&row.row));
            let own: std::collections::HashSet<_> = own.collect();
            let rows = new.galley.rows.iter();
            let fresh = rows.filter(|row| !own.contains(&Arc::as_ptr(&row.row)));
            fresh.map(|row| row.text()).collect::<Vec<_>>()
        };
        let middle = text[..text.len() / 2].rfind("three").unwrap();
        let mut typed = text.clone();
        typed.insert(middle, 'x');
        assert_eq!(fresh(&typed, f32::INFINITY), ["xthree"]);
        // Edits far apart, as Replace all and a formatter make them.
        let mut many = text.clone();
        many.insert_str(many.len() - 1, "\nlast");
        many.insert_str(middle, "new\nlines\n");
        many.insert(0, 'z');
        assert_eq!(
            fresh(&many, f32::INFINITY),
            ["zone", "new", "lines", "last"]
        );
        // At another width, only the lines that do not fit in it.
        let narrow = fresh(&text, 40.);
        assert!(narrow.len() > 1000);
        assert!(
            narrow
                .iter()
                .all(|row| ["    ", "two"].contains(&row.as_str()))
        );
    });
}

fn assert_same_rows(layout: &Layout, whole: &Galley) {
    assert_eq!(layout.galley.rect, whole.rect);
    assert_eq!(layout.galley.rows.len(), whole.rows.len());
    for (row, other) in layout.galley.rows.iter().zip(&whole.rows) {
        assert_eq!((row.pos, row.size), (other.pos, other.size));
        assert_eq!(row.ends_with_newline, other.ends_with_newline);
        assert_eq!(row.glyphs.len(), other.glyphs.len());
    }
}

#[test]
fn common_ends_never_overlap() {
    let long = "ab".repeat(5000);
    for (a, b, ends) in [
        ("", "", (0, 0)),
        ("aaa", "aa", (2, 0)),
        ("aXa", "aa", (1, 1)),
        ("x", "", (0, 0)),
        (&long, &long, (10_000, 0)),
        (
            &long,
            &format!("{}!{}", &long[..4999], &long[4999..]),
            (4999, 5001),
        ),
        (
            &long,
            &format!("{}!{}", &long[..9000], &long[9001..]),
            (9000, 999),
        ),
    ] {
        assert_eq!(common_ends(a, b), ends);
        assert_eq!(common_ends(b, a), ends);
    }
}

/// Shows a text field with a language's colors until they were read, and what was painted.
fn painted(
    (language, text): (&str, &str),
    scale: f32,
    wrap: f32,
    select: Range<usize>,
) -> [Arc<Galley>; 2] {
    let ctx = Context::default();
    ctx.set_fonts(kerning());
    ctx.set_pixels_per_point(scale);
    let mut kept = Kept::default();
    let mut found = None;
    let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(800., 600.));
    for _ in 0..10_000 {
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let mut draw = |ui: &mut Ui| {
            ui.style_mut().visuals.selection.bg_fill = Color32::RED;
            let field = ui.painter().add(egui::Shape::Noop);
            let layout = &mut kept.layout;
            let mut layouter = |ui: &Ui, text: &dyn egui::TextBuffer, width: f32| {
                let now = Layout::of(ui, layout.as_ref(), text.as_str(), width);
                layout.insert(now).galley.clone()
            };
            let id = Id::new("field");
            ui.memory_mut(|m| m.request_focus(id));
            let mut state = egui::text_edit::TextEditState::default();
            let ends = [select.start, select.end].map(egui::text::CCursor::new);
            let range = egui::text::CCursorRange::two(ends[0], ends[1]);
            state.cursor.set_char_range(Some(range));
            state.store(ui.ctx(), id);
            let mut text = text.to_owned();
            let output = TextEdit::multiline(&mut text)
                .id(id)
                .desired_width(wrap)
                .layouter(&mut layouter)
                .show(ui);
            let job = kept.layout.as_ref().unwrap().galley.job.clone();
            kept.colors.update(ui, &job, Some(language));
            let shown = paint::rows_in_view(&output, ui.clip_rect());
            kept.paint(ui, field, &output, shown, false);
            let ours = ui.ctx().graphics(|layers| {
                let list = layers.get(ui.layer_id()).unwrap();
                list.all_entries().find_map(|entry| match &entry.shape {
                    egui::Shape::Text(text) => Some(text.galley.clone()),
                    _ => None,
                })
            });
            // What the editor painted before: egui's own layout of the colored text.
            let theme = egui_extras::syntax_highlighting::CodeTheme::from_style(ui.style());
            let mut job = egui_extras::syntax_highlighting::highlight(
                ui.ctx(),
                ui.style(),
                &theme,
                &text,
                language,
            );
            job.wrap.max_width = output.galley.job.wrap.max_width;
            found = ours.zip(Some(ui.fonts(|fonts| fonts.layout_job(job))));
        };
        let _ = ctx.run(input, |ctx| {
            CentralPanel::default().show(ctx, |ui| ScrollArea::both().show(ui, &mut draw));
        });
        if kept.colors.is_fresh() {
            let (ours, theirs) = found.unwrap();
            return [ours, theirs];
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("the colors were never read");
}

#[test]
fn the_characters_in_view_are_painted_as_egui_paints_them() {
    let text =
        "// 한글 😀 AV comment\nfn main() {\n\tlet a = \"text\";\n\n    call(a, 'b', 12)\r\n}\n";
    for (scale, wrap) in [(1., f32::INFINITY), (1.25, 90.), (1.5, 70.), (2., 70.)] {
        let [ours, theirs] = painted(("rs", text), scale, wrap, 0..0);
        let triangles = |galley: &Galley| {
            let mut all = vec![];
            for row in &galley.rows {
                for vertex in &row.visuals.mesh.vertices {
                    // In pixels, since the rows of the one have places of their own.
                    let place = (vertex.pos + row.pos.to_vec2()) * scale;
                    all.push((place.round(), vertex.uv, vertex.color));
                }
            }
            all
        };
        let (ours, theirs) = (triangles(&ours), triangles(&theirs));
        assert!(!ours.is_empty());
        assert_eq!(ours, theirs);
        let colors: std::collections::HashSet<_> = ours.iter().map(|(.., color)| color).collect();
        assert!(colors.len() > 2);

        // The line below slanted text is as sharp as egui's.
        let line = painted(("md", "*slanted*"), scale, wrap, 0..0).map(|galley| {
            let vertices = galley
                .rows
                .iter()
                .flat_map(|row| &row.visuals.mesh.vertices);
            let line = vertices.filter(|vertex| vertex.uv == egui::epaint::WHITE_UV);
            let heights: Vec<f32> = line.map(|vertex| vertex.pos.y).collect();
            assert!(!heights.is_empty());
            heights.iter().sum::<f32>() / heights.len() as f32
        });
        assert!((line[0] - line[1]).abs() < 0.01, "{line:?} at {scale}");
    }
}

#[test]
fn a_selection_lies_below_the_text_and_what_is_out_of_view_is_not_painted() {
    let text = "let a = 1;\n".repeat(2000);
    let [ours, theirs] = painted(("rs", &text), 1., f32::INFINITY, 4..text.len());
    // The rows in view, each with its part of the selection, and the text above all of them.
    let (last, selected) = ours.rows.split_last().unwrap();
    assert!((10..1000).contains(&selected.len()) && theirs.rows.len() == 2001);
    for row in selected {
        assert_eq!(row.visuals.mesh.vertices.len(), 4);
        assert_eq!(row.visuals.mesh.vertices[0].color, Color32::RED);
    }
    let shown = 4 * 7 * selected.len();
    assert_eq!(last.visuals.mesh.vertices.len(), shown);
}

#[test]
fn of_a_long_row_only_what_is_in_view_is_painted_and_where_egui_paints_it() {
    let text = format!("{}\nshort", "한글 😀 abc,\t".repeat(2000));
    for (scale, offset) in [(1., 0.), (1.25, 40_000.4), (2., 90_000.)] {
        in_window(scale, |ui| {
            // Another `Ui`, since the window's cannot be changed here.
            let place = egui::UiBuilder::new().max_rect(ui.max_rect());
            let mut ui = Ui::new(ui.ctx().clone(), Id::new("long"), place);
            let mut kept = Kept::default();
            let area = ScrollArea::both().scroll_offset(egui::vec2(offset, 0.));
            area.show(&mut ui, |ui| {
                let field = ui.painter().add(egui::Shape::Noop);
                let layout = &mut kept.layout;
                let mut layouter = |ui: &Ui, text: &dyn egui::TextBuffer, _: f32| {
                    let now = Layout::of(ui, None, text.as_str(), f32::INFINITY);
                    layout.insert(now).galley.clone()
                };
                let output = TextEdit::multiline(&mut text.as_str())
                    .layouter(&mut layouter)
                    .show(ui);
                let clip = output.text_clip_rect.expand(1.).intersect(ui.clip_rect());
                kept.paint(ui, field, &output, 0..2, false);
                let whole = egui_s(ui, &text, f32::INFINITY);
                let ours = ui.ctx().graphics(|layers| {
                    let list = layers.get(ui.layer_id()).unwrap();
                    let mut found = list.all_entries().filter_map(|entry| match &entry.shape {
                        egui::Shape::Text(text) => Some(text.clone()),
                        _ => None,
                    });
                    found.next().unwrap()
                });
                let glyphs = |galley: &Galley, all: &mut usize| {
                    let mut seen = vec![];
                    for row in &galley.rows {
                        for glyph in row.visuals.mesh.vertices.chunks(4) {
                            *all += 1;
                            let at = output.galley_pos.to_vec2() + row.pos.to_vec2();
                            let [from, to] = [glyph[0].pos + at, glyph[3].pos + at];
                            if Rect::from_two_pos(from, to).intersects(clip) {
                                let place = [from, to].map(|at| (at.to_vec2() * scale).round());
                                seen.push((place, glyph[0].uv));
                            }
                        }
                    }
                    seen
                };
                // What is added up must be small, or the sum is not exact far to the right.
                let text = &ours.galley.rows.last().unwrap().visuals.mesh;
                let near = text.calc_bounds().right();
                let (mut painted, mut all) = (0, 0);
                let ours = glyphs(&ours.galley, &mut painted);
                let theirs = glyphs(&whole, &mut all);
                assert!(ours.len() > 20, "{} at {offset}", ours.len());
                assert_eq!(ours, theirs);
                assert!(painted < ours.len() + 20 && all > 10_000);
                assert!(near < clip.width() + 100., "{near}");
            });
        });
    }
}

#[test]
fn colors_move_with_the_text_until_a_worker_has_read_it_again() {
    in_window(1., |ui| {
        let job = |text: &str| {
            Arc::new(LayoutJob {
                text: text.to_owned(),
                ..Default::default()
            })
        };
        let text = job("fn main() { \"text\" }\n// note\n");
        let mut colors = Colors::default();
        let read = |colors: &mut Colors, text: &Arc<LayoutJob>| {
            for _ in 0..10_000 {
                colors.update(ui, text, Some("rs"));
                if colors.is_fresh() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            panic!("the colors were never read");
        };
        let of = |colors: &Colors, text: &str| -> Vec<Option<Color32>> {
            let color = |at| colors.at(at).next().unwrap().1.map(|format| format.color);
            (0..text.len()).map(color).collect()
        };
        read(&mut colors, &text);
        let before = of(&colors, &text.text);
        let string = text.text.find("text").unwrap();
        let note = text.text.find("note").unwrap();
        assert_ne!(before[string], before[note]);

        // An edit inside of the string: at once, everything around it keeps its color.
        let mut typed = text.text.clone();
        typed.insert_str(string + 2, "한\n");
        let typed = job(&typed);
        colors.follow(&typed);
        let after = of(&colors, &typed.text);
        assert!(!colors.is_fresh());
        assert_eq!(after[..string], before[..string]);
        assert_eq!(after[string..string + 8], vec![before[string]; 8]);
        assert_eq!(after[string + 8..], before[string + 4..]);
        // An edit from inside of one token into another one.
        let cut = [&text.text[..string + 1], &text.text[note + 1..]].concat();
        colors.follow(&job(&cut));
        assert_eq!(of(&colors, &cut)[string + 1..], before[note + 1..]);

        // An edit while a text is read: what was found moves on, and it is read again.
        let quote = job("\"");
        let all = job("\"let b = 2;\n");
        colors.update(ui, &quote, Some("rs"));
        read(&mut colors, &all);
        let mut anew = Colors::default();
        read(&mut anew, &all);
        assert_eq!(of(&colors, &all.text), of(&anew, &all.text));

        // A file too large for colors has none.
        colors.update(ui, &all, None);
        assert_eq!(of(&colors, "x"), [None]);
    });
}

#[test]
fn a_link_to_a_note_has_the_color_of_a_link_in_the_source() {
    in_window(1., |ui| {
        let text = "# To [[Plan]]\n\nSee **[[a b#c|d]]**, `[[code]]` and \\[[no]]\n한 [[끝]]";
        let job = Arc::new(LayoutJob {
            text: text.to_owned(),
            ..Default::default()
        });
        let mut colors = Colors::default();
        for _ in 0..10_000 {
            colors.update(ui, &job, Some("md"));
            if colors.is_fresh() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let ink = ui.visuals().hyperlink_color;
        let mut linked = String::new();
        for (at, c) in text.char_indices() {
            let (_, format) = colors.at(at).next().unwrap();
            let format = format.unwrap();
            assert_eq!(format.color == ink, !format.underline.is_empty(), "{c}");
            linked.push(if format.color == ink { c } else { ' ' });
        }
        let found: Vec<_> = linked.split("  ").map(str::trim).collect();
        let found: Vec<_> = found.into_iter().filter(|s| !s.is_empty()).collect();
        assert_eq!(found, ["[[Plan]]", "[[a b#c|d]]", "[[끝]]"]);
    });
}
