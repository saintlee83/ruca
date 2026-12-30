//! A bounded read-only view of the source. Cells always remain text, including formulas.
use super::{Job, egui, io};

const BYTES: usize = 2 * 1024 * 1024;
const ROWS: usize = 5000;
const COLUMNS: usize = 64;
const CELLS: usize = 50_000;

pub(super) enum Table {
    Reading(Job<Rows>),
    Ready(Rows),
    Error(String),
}

pub(super) struct Rows {
    entries: Vec<csv::StringRecord>,
    columns: usize,
    clipped: bool,
}

fn read(text: &str, delimiter: u8) -> io::Result<Rows> {
    if text.len() > BYTES {
        return Err(io::Error::other(
            "Table previews are available up to 2 MiB. Use Edit to read the source.",
        ));
    }
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .delimiter(delimiter)
        .from_reader(text.as_bytes());
    let mut entries = Vec::new();
    let mut columns = 0;
    let mut cells = 0;
    let mut clipped = false;
    for row in reader.records() {
        let row = row.map_err(|_| {
            io::Error::other("Ruca could not read these rows. Open Edit to check the source.")
        })?;
        let count = row.len().min(COLUMNS);
        if entries.len() == ROWS || cells + count > CELLS {
            clipped = true;
            break;
        }
        columns = columns.max(count);
        cells += count;
        if row.len() > COLUMNS {
            clipped = true;
            entries.push(row.iter().take(COLUMNS).collect());
        } else {
            entries.push(row);
        }
    }
    Ok(Rows {
        entries,
        columns,
        clipped,
    })
}

impl Table {
    pub(super) fn load(ctx: &egui::Context, text: &str, delimiter: u8) -> Self {
        if text.len() > BYTES {
            return Self::Error(
                "Table previews are available up to 2 MiB. Use Edit to read the source.".into(),
            );
        }
        let text = text.to_owned();
        Self::Reading(Job::start(ctx, move || read(&text, delimiter)))
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui) {
        if let Self::Reading(job) = self
            && let Some(done) = job.poll()
        {
            *self = match done {
                Ok(rows) => Self::Ready(rows),
                Err(e) => Self::Error(e.to_string()),
            };
        }
        match self {
            Self::Reading(_) => {
                ui.spinner();
            }
            Self::Error(why) => {
                ui.label(why.as_str());
            }
            Self::Ready(rows) => rows.show(ui),
        }
    }
}

impl Rows {
    fn show(&self, ui: &mut egui::Ui) {
        if self.entries.is_empty() {
            ui.weak("No rows yet. Choose Edit to enter data.");
            return;
        }
        let count = format!("{} rows · {} columns", self.entries.len(), self.columns);
        if self.clipped {
            ui.weak(format!("Showing {count}. Open Edit for the complete file."));
        } else {
            ui.weak(count);
        }
        let line = ui.spacing().interact_size.y.max(24.);
        let width = 168.;
        egui::ScrollArea::both().auto_shrink(false).show_rows(
            ui,
            line,
            self.entries.len(),
            |ui, visible| {
                for at in visible {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.;
                        ui.add_sized(
                            [48., line],
                            egui::Label::new(
                                egui::RichText::new((at + 1).to_string()).monospace().weak(),
                            ),
                        );
                        for column in 0..self.columns {
                            let value = self.entries[at].get(column).unwrap_or("");
                            let sample = &value[..value.floor_char_boundary(512)];
                            let text = sample.replace(['\n', '\r'], " ↵ ");
                            let rect = egui::vec2(width, line);
                            let (rect, response) =
                                ui.allocate_exact_size(rect, egui::Sense::hover());
                            if at % 2 == 0 || response.hovered() {
                                let color = if response.hovered() {
                                    ui.visuals().widgets.hovered.bg_fill
                                } else {
                                    ui.visuals().faint_bg_color
                                };
                                ui.painter().rect_filled(rect, 2., color);
                            }
                            let label = egui::Label::new(text).truncate().selectable(true);
                            ui.put(rect.shrink2(egui::vec2(6., 0.)), label)
                                .on_hover_ui(|ui| {
                                    ui.set_max_width(460.);
                                    ui.weak(format!("Row {} · Column {}", at + 1, column + 1));
                                    ui.label(&value[..value.floor_char_boundary(2048)]);
                                    if value.len() > 2048 {
                                        ui.weak("Open Edit for the complete value.");
                                    }
                                });
                        }
                    });
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_preserves_quoted_separators_blank_cells_and_newlines() {
        let table = read(
            "kind,value,\r\n\"a,b\",\"two\nlines\",끝\nx,\"a\"\"b\"\n",
            b',',
        )
        .unwrap();
        assert_eq!(table.entries.len(), 3);
        assert_eq!(table.entries[0].get(2), Some(""));
        assert_eq!(table.entries[1].get(0), Some("a,b"));
        assert_eq!(table.entries[1].get(1), Some("two\nlines"));
        assert_eq!(table.entries[2].get(1), Some("a\"b"));
        let tsv = read("=SUM(A1)\t003\ttext,more\n", b'\t').unwrap();
        assert_eq!(tsv.entries[0].get(1), Some("003"));
        assert_eq!(tsv.entries[0].get(2), Some("text,more"));
    }

    #[test]
    fn very_large_tables_have_a_bounded_preview_and_no_source_changes() {
        let text = "value,".repeat(300_000);
        let rows = read(&text, b',').unwrap();
        assert!(rows.clipped);
        assert_eq!(rows.entries[0].len(), COLUMNS);
        assert!(read(&"x".repeat(BYTES + 1), b',').is_err());
    }
}
