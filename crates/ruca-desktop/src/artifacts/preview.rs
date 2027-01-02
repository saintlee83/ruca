//! Convert a published snapshot into inert labels. No original HTML is fed
//! to WebKit and no resource locator is ever given to an image or link widget.
//! In particular, a published filename confers no workspace file access.
use crate::theme;
use eframe::egui::{self, RichText, Ui};
use ruca_artifacts::preview::{Block, Preview};

const SOURCE_CHUNK: usize = 32 * 1024;

pub(crate) struct Document {
    pub source: String,
    blocks: Vec<Block>,
    clipped: bool,
    offsets: Vec<usize>,
}

impl Document {
    pub fn parse(source: String, markdown: bool) -> Self {
        // Bound the per-frame paint cost. Full UTF-8 source is available by
        // independent pages, including for a large single-line document.
        let Preview { blocks, clipped } = Preview::parse(&source, markdown);
        let mut offsets = vec![0];
        let mut pos = 0;
        while pos < source.len() {
            pos = source.floor_char_boundary(source.len().min(pos + SOURCE_CHUNK));
            offsets.push(pos);
        }
        if offsets.len() == 1 {
            offsets.push(0);
        }
        Self {
            clipped,
            blocks,
            source,
            offsets,
        }
    }

    pub fn show(&self, ui: &mut Ui, source: bool, page: &mut usize) {
        if source {
            let count = self.offsets.len() - 1;
            *page = (*page).min(count - 1);
            if count > 1 {
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(*page > 0, egui::Button::new("Previous"))
                        .clicked()
                    {
                        *page -= 1;
                    }
                    ui.weak(format!("Page {} of {count}", *page + 1));
                    if ui
                        .add_enabled(*page + 1 < count, egui::Button::new("Next"))
                        .clicked()
                    {
                        *page += 1;
                    }
                });
            }
        } else {
            ui.weak("Static preview · Scripts, links and external resources are disabled.");
            if self.clipped {
                ui.weak("Preview shortened. The source has the full document.");
            }
        }
        egui::ScrollArea::vertical()
            .id_salt(("content", source, *page))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                if source {
                    let chunk = &self.source[self.offsets[*page]..self.offsets[*page + 1]];
                    ui.add(
                        egui::Label::new(RichText::new(chunk).monospace().size(12.))
                            .wrap()
                            .selectable(true),
                    );
                } else if self.blocks.is_empty() {
                    ui.weak("No static text to preview. The source shows what this document has.");
                } else {
                    for block in &self.blocks {
                        show_block(block, ui);
                    }
                }
            });
    }
}

fn show_block(block: &Block, ui: &mut Ui) {
    if block.rule {
        ui.separator();
        return;
    }
    let p = theme::palette(ui.ctx());
    let mut job = egui::text::LayoutJob::default();
    let size = match block.heading {
        1 => 23.,
        2 => 20.,
        3 => 17.,
        4..=6 => 15.,
        _ => 14.,
    };
    if block.heading > 0 {
        ui.add_space(5.);
    }
    for (style, text) in &block.runs {
        let ink = if block.quote {
            p.muted_foreground
        } else {
            p.foreground
        };
        let font_id = if style.code || block.pre {
            theme::mono(12.5)
        } else {
            theme::sans(size + if style.strong { 1. } else { 0. })
        };
        job.append(
            text,
            0.,
            egui::TextFormat {
                font_id,
                color: if style.strong || block.heading > 0 {
                    ui.visuals().strong_text_color()
                } else {
                    ink
                },
                italics: style.em || block.quote,
                strikethrough: if style.strike {
                    egui::Stroke::new(1., ink)
                } else {
                    egui::Stroke::NONE
                },
                background: if style.code && !block.pre {
                    p.wash(0.09)
                } else {
                    egui::Color32::TRANSPARENT
                },
                ..Default::default()
            },
        );
    }
    let label = egui::Label::new(job).wrap().selectable(true);
    if block.pre || block.quote {
        egui::Frame::new()
            .fill(p.wash(0.05))
            .corner_radius(6)
            .inner_margin(8)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.add(label);
            });
    } else {
        ui.add(label);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(doc: &Document) -> String {
        doc.blocks
            .iter()
            .map(|line| {
                line.runs
                    .iter()
                    .map(|(_, text)| text.as_str())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn static_html_keeps_lists_preformatted_text_and_alt_text_without_attributes_or_active_tags() {
        let html = r#"<h2>Overview &amp; 예시</h2><ol><li>One</li><li>Two</li></ol><img src="file:///tmp/forbidden" alt="caption"><iframe>hidden frame</iframe><p>Summary <b>done</b></p><style>@import 'no.css';</style><pre>a  b
  two</pre><script type='text/plain'>hidden text</script>"#;
        let doc = Document::parse(html.into(), false);
        assert_eq!(
            text(&doc),
            "Overview & 예시\n1. One\n2. Two\ncaption\nSummary done\na  b\n  two"
        );
        assert_eq!(doc.blocks[0].heading, 2);
        assert!(doc.blocks.last().unwrap().pre);
        assert!(doc.blocks[4].runs.last().unwrap().0.strong);
        assert_eq!(doc.source, html);
    }

    #[test]
    fn a_list_with_paragraphs_keeps_each_marker_beside_its_text() {
        let doc = Document::parse(
            "1. one\n\n   more\n\n2. two\n\n- [x] done\n\n- b".into(),
            true,
        );
        assert_eq!(text(&doc), "1. one\nmore\n2. two\n• [x] done\n• b");
    }

    #[test]
    fn markdown_links_images_and_raw_tags_are_inert_and_utf8_source_pages_round_trip() {
        let src = "# 제목\n\n[Website](https://example.invalid/path) ![Alt](file:///tmp/private)\n\n<b>literal</b>";
        let text_only = text(&Document::parse(src.into(), true));
        assert!(text_only.contains("Website Alt"));
        assert!(text_only.contains("<b>literal</b>"));
        assert!(!text_only.contains("https://") && !text_only.contains("file:"));
        let large = "한글🙂".repeat(57_000);
        let doc = Document::parse(large.clone(), false);
        assert!(doc.clipped);
        let rebuilt = doc
            .offsets
            .windows(2)
            .map(|w| &doc.source[w[0]..w[1]])
            .collect::<String>();
        assert_eq!(rebuilt, large);
    }
}
