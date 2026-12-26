//! Paints the characters in view in place of the text field's own layout, which has none.
use super::{Kept, egui};
use egui::{
    Color32, Galley, Rangef, Rect, Shape, Ui,
    emath::GuiRounding as _,
    epaint::{
        Mesh, TextShape, Vertex,
        text::{Glyph, PlacedRow, Row, RowVisuals},
    },
    layers::ShapeIdx,
    pos2,
    text_edit::TextEditOutput,
};
use std::{ops::Range, sync::Arc};

/// The rows of a text field that a clip rectangle shows.
pub(in crate::workbench) fn rows_in_view(output: &TextEditOutput, clip: Rect) -> Range<usize> {
    let rows = &output.galley.rows;
    let clip = clip.translate(-output.galley_pos.to_vec2());
    let first = rows.partition_point(|row| row.max_y() < clip.top());
    // A pane too small to show anything has a clip rectangle turned inside out.
    let end = rows.partition_point(|row| row.min_y() <= clip.bottom());
    first..end.max(first)
}

/// The characters of a row between two places in it, and a few more whose ink may reach there.
pub(in crate::workbench) fn columns_in_view(row: &Row, view: Rangef) -> Range<usize> {
    let view = view.expand(row.height());
    let first = row.glyphs.partition_point(|g| g.max_x() < view.min);
    let end = row.glyphs.partition_point(|g| g.pos.x <= view.max);
    first..end.max(first)
}

impl Kept {
    /// `field` is a shape painted before the text field.
    pub fn paint(&self, ui: &Ui, field: ShapeIdx, output: &TextEditOutput, shown: Range<usize>) {
        let Some(layout) = &self.layout else {
            return;
        };
        let painter = ui.painter_at(output.text_clip_rect.expand(1.));
        let index = ui.ctx().graphics(|layers| {
            let mut entries = layers.get(ui.layer_id())?.all_entries().skip(field.0);
            entries.position(|entry| match &entry.shape {
                Shape::Text(text) => Arc::ptr_eq(&text.galley.job, &output.galley.job),
                _ => false,
            })
        });
        let Some(index) = index else {
            return;
        };
        let pixels_per_point = ui.ctx().pixels_per_point();
        let top = output
            .galley
            .rows
            .get(shown.start)
            .map_or(0., |row| row.pos.y);
        // Far to the right a place has no fractions left: the triangles are kept close to it.
        let view = painter.clip_rect().translate(-output.galley_pos.to_vec2());
        let left = view.left().max(0.).floor();
        let mut mesh = Mesh::default();
        for index in shown.clone() {
            let row = &output.galley.rows[index];
            // A row inside a fold has no height.
            if row.height() > 0. {
                let offset = egui::vec2(row.pos.x - left, row.pos.y - top);
                let columns = columns_in_view(row, view.x_range());
                let first = layout.start(index).char + columns.start;
                let glyphs = &row.glyphs[columns];
                self.glyphs(&mut mesh, glyphs, layout.place(first).byte, offset, ui);
            }
        }
        // egui makes no row but by laying a text out.
        let mut text = Row::clone(&layout.probe.rows[0]);
        text.glyphs.clear();
        text.visuals = RowVisuals {
            mesh_bounds: mesh.calc_bounds(),
            glyph_index_start: 0,
            glyph_vertex_range: 0..mesh.vertices.len(),
            mesh,
        };
        let mut galley = Galley::concat(output.galley.job.clone(), &[], pixels_per_point);
        // What is selected is painted in the rows, below the text.
        galley.rows = output.galley.rows[shown].to_vec();
        galley.rows.push(PlacedRow {
            pos: pos2(left, top),
            row: Arc::new(text),
        });
        galley.rect = output.galley.rect;
        galley.mesh_bounds = output.galley.rect;
        let color = ui.visuals().text_color();
        painter.set(
            ShapeIdx(field.0 + index),
            TextShape::new(output.galley_pos, Arc::new(galley), color),
        );
    }

    /// The triangles egui paints a row's characters with. The first one is at `byte`.
    fn glyphs(
        &self,
        mesh: &mut Mesh,
        glyphs: &[Glyph],
        mut byte: usize,
        offset: egui::Vec2,
        ui: &Ui,
    ) {
        let pixels_per_point = ui.ctx().pixels_per_point();
        let mut formats = self.colors.at(byte);
        let (mut end, mut format) = formats.next().unwrap_or((usize::MAX, None));
        for glyph in glyphs {
            while byte >= end {
                (end, format) = formats.next().unwrap_or((usize::MAX, None));
            }
            byte += glyph.chr.len_utf8();
            let color = format.map_or(Color32::PLACEHOLDER, |format| format.color);
            let underline = format.map(|format| format.underline);
            if let Some(underline) = underline.filter(|line| !line.is_empty()) {
                let mut y = glyph.logical_rect().bottom();
                underline.round_center_to_pixel(pixels_per_point, &mut y);
                let line = Rect::from_x_y_ranges(glyph.pos.x..=glyph.max_x(), y - 0.5..=y + 0.5);
                mesh.add_colored_rect(line.translate(offset), color);
            }
            let from = glyph.uv_rect;
            if from.is_nothing() {
                continue;
            }
            let place = (glyph.pos + from.offset).round_to_pixels(pixels_per_point);
            let rect = Rect::from_min_size(place + offset, from.size);
            let at = |[x, y]: [u16; 2]| pos2(x.into(), y.into());
            let uv = Rect::from_min_max(at(from.min), at(from.max));
            let first = mesh.vertices.len();
            mesh.add_rect_with_uv(rect, uv, color);
            if format.is_some_and(|format| format.italics) {
                for Vertex { pos, .. } in &mut mesh.vertices[first..first + 2] {
                    pos.x += rect.height() * 0.25;
                }
            }
        }
    }
}
