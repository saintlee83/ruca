//! What a rewind, or undoing one, does to the workspace's files: whether they go along, and each of
//! them by its name.
use super::{Job, count, egui, theme};
use crate::{
    chat::{hidden, outputs},
    controls, focus,
};
use egui::{Align, Label, Layout, Margin, RichText, Sense, Ui, vec2};
use ruca_sessions::chat::rewind::Files;
use ruca_workspace::file_snapshots::{Does, Listed};
use std::ops::Range;

/// The files that are listed before the user asks for all of them.
const SHOWN: usize = 8;
/// What an earlier rewind or its undo put back is written outside of any turn too.
const OUTSIDE: &str = "last changed while this chat was not working: by you, another chat, a program or an earlier rewind";
const ROW: f32 = 20.;
/// The height of the list of all.
const HEIGHT: f32 = 220.;

pub(super) struct Choice {
    undo: bool,
    looking: Option<Job<Files>>,
    /// What it does to the files, or why they can't go along.
    found: Option<Result<Files, String>>,
    /// The files go along.
    pub chosen: bool,
    all: bool,
    offset: f32,
}

impl Choice {
    /// Whoever undoes a rewind of the files wants them back, as far as that can be. A rewind takes
    /// them along only when it is told to.
    pub fn new(looking: Job<Files>, undo: bool) -> Self {
        Self {
            undo,
            looking: Some(looking),
            found: None,
            chosen: undo,
            all: false,
            offset: 0.,
        }
    }

    pub fn poll(&mut self) {
        let Some(found) = self.looking.as_ref().and_then(Job::poll) else {
            return;
        };
        self.looking = None;
        self.chosen &= found.as_ref().is_ok_and(|f| !f.plan.files.is_empty());
        self.found = Some(found.map_err(|e| e.to_string()));
    }

    /// Whether the user could see all that is about to be done.
    pub fn ready(&self) -> bool {
        !self.chosen
            || self
                .found
                .as_ref()
                .is_some_and(|files| files.as_ref().is_ok_and(Files::all_confirmed))
    }

    pub fn into_files(self) -> Option<Files> {
        self.found.and_then(Result::ok).filter(|_| self.chosen)
    }

    pub fn show(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        let text = |ui: &mut Ui, text: &str, ink| {
            let text = RichText::new(text).size(13.).color(ink);
            ui.add(Label::new(text).wrap());
        };
        let (can, note) = match &self.found {
            None => (false, "Checking file snapshot…".to_owned()),
            Some(Ok(files)) => (!files.plan.files.is_empty(), told(files, self.undo)),
            Some(Err(why)) => (false, why.clone()),
        };
        let label = if self.undo {
            "Also bring the workspace files back"
        } else {
            "Also rewind workspace files"
        };
        ui.add_enabled(can, egui::Checkbox::new(&mut self.chosen, label));
        text(ui, &note, p.muted_foreground);
        let Some(Ok(files)) = &mut self.found else {
            return;
        };
        if self.chosen {
            let additional: Vec<_> = files
                .plan
                .additional_changes()
                .map(|file| (file.path.clone(), file.does))
                .collect();
            if !additional.is_empty() {
                ui.label("Confirm each additional file");
                for (path, does) in additional {
                    let mut accepted = files.confirmed(&path);
                    let label = match does {
                        Does::Deleted => format!("Delete {path}"),
                        Does::BroughtBack => format!("Bring back {path}"),
                        Does::PutBack => format!("Replace {path}"),
                    };
                    if ui.checkbox(&mut accepted, label).changed() {
                        files.confirm_file(&path, accepted);
                    }
                }
            }
        }
        let files = &files.plan.files;
        let foreign = files.iter().filter(|file| file.foreign).count();
        if foreign > 0 {
            let (was, they) = match foreign {
                1 => ("was", "It is"),
                _ => ("were", "They are"),
            };
            let when = if self.undo {
                "changed again since the rewind".to_owned()
            } else {
                format!("{was} {OUTSIDE}")
            };
            let of = count(foreign as u64, "file");
            let note = format!("{of} {when}. {they} listed first, and this undoes that too.");
            text(ui, &note, p.status_warning);
        }
        if can {
            ui.add_space(2.);
            list(ui, files, &mut self.all, &mut self.offset);
        }
    }
}

/// What happens to the files in all, or why nothing does.
fn told(files: &Files, undo: bool) -> String {
    let plan = &files.plan;
    let (back, deleted) = (plan.put_back() as u64, plan.deleted() as u64);
    let (before, made, others) = if undo {
        (
            "the rewind",
            "that it brought back",
            "Other files stay as they are, as do commits, staged changes and unsaved text in open tabs.",
        )
    } else {
        (
            "this message",
            "made since",
            "Files that Git ignores, submodules and files over 10 MB stay as they are, as do commits, staged changes and unsaved text in open tabs.",
        )
    };
    let mut does = vec![];
    if back > 0 {
        does.push(format!(
            "puts {} back as before {before}",
            count(back, "file")
        ));
    }
    if deleted > 0 {
        does.push(format!("deletes {} {made}", count(deleted, "file")));
    }
    let mut text = if does.is_empty() {
        format!("The files are as they were before {before}.")
    } else {
        let all = if undo {
            ""
        } else {
            " It undoes the edits of the agent, your own and those of others."
        };
        format!(
            "This {}.{all} Copies of those files as they are now stay for 30 days. {others}",
            does.join(" and ")
        )
    };
    if plan.left > 0 {
        text += &format!(
            " {} can't be put back: too large by now, behind a link, in a repository of its own, or with access rules for other accounts.",
            count(plan.left as u64, "more file")
        );
    }
    if let Some(copies) = &plan.unfinished {
        text += &format!(
            " Ruca was closed while it put files back earlier. Copies of the files from before that are in {}.",
            copies.display()
        );
    }
    text
}

fn list(ui: &mut Ui, files: &[Listed], all: &mut bool, offset: &mut f32) {
    let p = theme::palette(ui.ctx());
    egui::Frame::new()
        .stroke(p.hairline())
        .corner_radius(8)
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.;
            let rows = |ui: &mut Ui, shown: Range<usize>| {
                for file in &files[shown] {
                    row(ui, file, p);
                }
            };
            if !*all {
                rows(ui, 0..files.len().min(SHOWN));
                let more = files.len().saturating_sub(SHOWN);
                *all = more > 0
                    && controls::ghost_button(ui, true, &format!("Show {more} more")).clicked();
                return;
            }
            let last = (ROW * files.len() as f32 - HEIGHT).max(0.);
            let mut area = egui::ScrollArea::vertical()
                .id_salt("rewind-files")
                .auto_shrink([false, true])
                .max_height(HEIGHT);
            if last > 0. {
                let room =
                    egui::Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), HEIGHT));
                let place = ui.interact(room, ui.id().with("files"), Sense::click());
                ui.ctx().accesskit_node_builder(place.id, |node| {
                    node.set_role(egui::accesskit::Role::ScrollView);
                    node.set_label("Files");
                });
                focus::takes_keys(&place);
                if place.has_focus()
                    && let Some(to) = outputs::keys(ui, place.id, (ROW, HEIGHT, last), *offset)
                {
                    area = area.vertical_scroll_offset(to);
                }
            }
            let beside = |ui: &mut Ui, shown| {
                // The bar lies over what is at the edge.
                ui.set_max_width(ui.available_width() - 12.);
                rows(ui, shown);
            };
            *offset = area.show_rows(ui, ROW, files.len(), beside).state.offset.y;
        });
}

fn row(ui: &mut Ui, file: &Listed, p: theme::Palette) {
    let does = match file.does {
        Does::PutBack => "Put back",
        Does::Deleted => "Deleted",
        Does::BroughtBack => "Brought back",
    };
    // A name can hold line breaks and characters that hide or turn others around.
    let path = file.path.replace(['\n', '\r', '\t'], " ");
    let path = hidden::strip(&path, None, None).0;
    let ink = if file.foreign {
        p.status_warning
    } else {
        p.foreground
    };
    let room = vec2(ui.available_width(), ROW);
    ui.allocate_ui_with_layout(room, Layout::right_to_left(Align::Center), |ui| {
        ui.label(RichText::new(does).size(12.).color(p.muted_foreground));
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            // The name first, since what has no room is cut at the end.
            let (folder, name) = path.rsplit_once('/').unwrap_or(("", &path));
            let part = |ink| egui::TextFormat::simple(egui::FontId::proportional(12.), ink);
            let mut text = egui::text::LayoutJob::default();
            text.append(name, 0., part(ink));
            if !folder.is_empty() {
                text.append(&format!("  {folder}"), 0., part(p.muted_foreground));
            }
            ui.add(Label::new(text).truncate()).on_hover_text(&path);
        });
    });
}
