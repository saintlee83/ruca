//! Orca's Open Log: the file an agent keeps a session in, to read in Ruca. It is only read, off
//! the window's thread, and nothing of it is kept.
use super::parse::WINDOW;
use crate::{chat::hidden, controls, icons::Icon, job::Job, terminal::open_regular};
use eframe::egui::{self, Context, Label, RichText, TextStyle};
use ruzstd::decoding::StreamingDecoder;
use std::{
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

// shortcut: of a bigger file only the end is shown; read in pages when someone needs its start.
const LIMIT: u64 = 16 * 1024 * 1024;
/// The characters of a row. A record is one line and can be megabytes long.
const WIDTH: usize = 120;

/// Whether an agent's file is text. OpenCode keeps its sessions in one database.
pub(super) fn readable(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e == "json" || e == "jsonl" || e == "zst")
}

struct Text {
    body: String,
    /// Where each row starts.
    rows: Vec<u32>,
    /// Which part of the file this is, if it is not all of it.
    part: Option<&'static str>,
}

pub(crate) struct Log {
    title: String,
    path: PathBuf,
    job: Option<Job<Text>>,
    text: Option<Result<Text, String>>,
}

fn read(path: &Path, limit: u64) -> io::Result<Text> {
    let (mut file, meta) = open_regular(path)?;
    let mut bytes = vec![];
    let mut part = None;
    if path.extension().is_some_and(|e| e == "zst") {
        // A small packed file can hold gigabytes.
        StreamingDecoder::new_with_max_window_size(file, WINDOW)
            .map_err(io::Error::other)?
            .take(limit + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limit {
            bytes.truncate(limit as usize);
            part = Some("Showing the first 16 MiB of this file.");
        }
    } else {
        let from = meta.len().saturating_sub(limit);
        file.seek(SeekFrom::Start(from))?;
        file.take(limit).read_to_end(&mut bytes)?;
        if from > 0 {
            part = Some("Showing the last 16 MiB of this file.");
        }
    }
    let body = String::from_utf8_lossy(&bytes).into_owned();
    let mut rows = vec![0];
    let mut width = 0;
    for (at, c) in body.char_indices() {
        if width == WIDTH && c != '\n' {
            rows.push(at as u32);
            width = 0;
        }
        width += 1;
        if c == '\n' && at + 1 < body.len() {
            rows.push(at as u32 + 1);
            width = 0;
        }
    }
    Ok(Text { body, rows, part })
}

impl Text {
    fn row(&self, at: usize) -> &str {
        let end = self
            .rows
            .get(at + 1)
            .map_or(self.body.len(), |end| *end as usize);
        self.body[self.rows[at] as usize..end].trim_end_matches(['\r', '\n'])
    }
}

impl Log {
    pub(crate) fn open(ctx: &Context, title: String, path: PathBuf) -> Self {
        let mut log = Self {
            title,
            path,
            job: None,
            text: None,
        };
        log.read(ctx);
        log
    }

    fn read(&mut self, ctx: &Context) {
        let path = self.path.clone();
        self.job = Some(Job::start(ctx, move || read(&path, LIMIT)));
    }

    /// Shows it over the window; says whether it stays open.
    pub(crate) fn show(&mut self, ctx: &Context) -> bool {
        if let Some(read) = self.job.as_ref().and_then(Job::poll) {
            self.job = None;
            self.text = Some(read.map_err(|error| format!("Couldn't open the log. {error}")));
        }
        let size = ctx.screen_rect().size();
        let (mut close, mut again) = (false, false);
        let modal = egui::Modal::new("agent-session-log".into())
            .frame(controls::dialog_frame(ctx).inner_margin(14))
            .show(ctx, |ui| {
                ui.set_width((size.x - 60.0).clamp(230.0, 940.0));
                ui.set_height((size.y - 96.0).clamp(128.0, 660.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                    close = controls::small_icon_button(ui, Icon::Close, "Close log").clicked();
                    again = controls::small_icon_button(ui, Icon::Refresh, "Read again").clicked();
                    if self.job.is_some() {
                        crate::motion::spinner(ui);
                    }
                    ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                        ui.add(Label::new(RichText::new(&self.title).strong()).truncate());
                        let path = self.path.display().to_string();
                        ui.add(Label::new(RichText::new(path).weak().size(11.5)).truncate());
                    });
                });
                ui.separator();
                let text = match &self.text {
                    None => return,
                    Some(Err(why)) => {
                        ui.colored_label(ui.visuals().error_fg_color, why);
                        return;
                    }
                    Some(Ok(text)) => text,
                };
                if let Some(part) = text.part {
                    ui.weak(part);
                }
                let height = ui.text_style_height(&TextStyle::Monospace);
                egui::ScrollArea::both()
                    .auto_shrink([false, false])
                    .show_rows(ui, height, text.rows.len(), |ui, rows| {
                        for at in rows {
                            // Hidden characters could make a record read as another one.
                            let row = RichText::new(hidden::reveal(text.row(at))).monospace();
                            ui.add(Label::new(row).extend().selectable(true));
                        }
                    });
            });
        if again {
            self.read(ctx);
        }
        !close && !modal.should_close()
    }
}

#[test]
fn a_log_is_cut_into_rows_and_a_big_one_shows_its_end() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("a.jsonl");
    let long = "한".repeat(WIDTH + 1);
    std::fs::write(&path, format!("one\r\n{long}\n\nlast\n")).unwrap();
    let rows = |text: &Text| -> Vec<String> {
        (0..text.rows.len())
            .map(|at| text.row(at).to_owned())
            .collect()
    };
    let text = read(&path, LIMIT).unwrap();
    assert_eq!(rows(&text), ["one", &"한".repeat(WIDTH), "한", "", "last"]);
    assert!(text.part.is_none());
    // The cut is in the middle of a character.
    let text = read(&path, 8).unwrap();
    assert_eq!(rows(&text).last().unwrap(), "last");
    assert!(text.part.is_some());
    // Exactly one row wide.
    std::fs::write(&path, format!("{}\nnext", "a".repeat(WIDTH))).unwrap();
    assert_eq!(rows(&read(&path, LIMIT).unwrap()).len(), 2);
}
