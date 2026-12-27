//! Going on in the editor from a line of a diff. There is one text of a file with unsaved edits,
//! the editor's, so a diff has no field of its own: it says which line, and the editor shows it.
use super::{DiffView, Line, alignment, locate, ranges};
use crate::toast;
use eframe::egui::{self, Context, Key, Modifiers};
use ruca_workspace::comparison::file::Source;
use std::collections::HashMap;

/// What a diff offers of this.
#[derive(Clone, Copy)]
pub(crate) struct Edits {
    /// Why the lines on the new side are not those of a file on disk that can be edited.
    pub refused: Option<&'static str>,
    /// The comparison ends at the files on disk. All files of its page keep room for the pencil.
    pub(super) on_disk: bool,
    /// The editor has edits of this file that are not saved, so they are not in the diff.
    pub unsaved: bool,
}

impl Edits {
    /// What the button of a file is called, and why it is off.
    pub fn label(&self, path: &str) -> String {
        let unsaved = if self.unsaved {
            ", which has unsaved edits in the editor"
        } else {
            ""
        };
        match self.refused {
            Some(why) => format!("Edit {path}{unsaved}: {why}"),
            None => format!("Edit {path}{unsaved}"),
        }
    }
}

impl Default for Edits {
    fn default() -> Self {
        Self {
            refused: Some(NO_LINES),
            on_disk: false,
            unsaved: false,
        }
    }
}

const NO_LINES: &str = "The diff shows no lines of this file.";
const CONFLICT: &str = "This file has conflicts. Settle them in the Conflicts tab.";
const SUBMODULE: &str = "Open the submodule as a workspace to edit its files.";
pub(super) const PULL: &str =
    "This is the pull request on GitHub. Check it out to edit its files here.";

/// Why a comparison does not end at the files on disk.
fn fixed(source: &Source) -> Option<&'static str> {
    Some(match source {
        Source::Unstaged | Source::Untracked => return None,
        Source::Staged => {
            "This is what is staged. Edit the file in the editor or the unstaged changes, then stage it again."
        }
        Source::Committed(_) | Source::Commit(_) => {
            "This is what was committed. Edit the file in the editor or the unstaged changes."
        }
        Source::Submodule { .. } => SUBMODULE,
    })
}

/// A line of a file to go on with in the editor.
pub(crate) struct Edit {
    pub path: String,
    line: usize,
    /// The lines of the file that the diff shows, each with its number.
    known: Vec<(usize, String)>,
}

impl Edit {
    /// Where the line is in `text`, which can have edits that the diff does not show, and
    /// whether it is the same one there.
    pub fn place(&self, text: &str) -> (usize, bool) {
        let now: Vec<_> = text.split('\n').map(ranges::bare).collect();
        let at = self.known.partition_point(|(line, _)| *line < self.line);
        let still = |(line, text): &(usize, String)| now.get(line - 1) == Some(&text.as_str());
        // Where the diff leaves out lines above, others like these can have come to their place.
        let all_above = at + 1 == self.line;
        let checked = if all_above { at + 1 } else { self.known.len() };
        if self.known.iter().take(checked).all(still) {
            return (self.line.min(now.len()), true);
        }
        // What is there only once, before and now, says how far the lines around it moved.
        let (from, before) = once(self.known.iter().map(|(line, text)| (line - 1, &**text)));
        let (to, after) = once(now.iter().copied().enumerate());
        let pairs = alignment::matches(&before, &after);
        let pairs: Vec<_> = pairs.iter().map(|(a, b)| (from[*a], to[*b])).collect();
        let line = self.line - 1;
        let next = pairs.partition_point(|(old, _)| *old < line);
        let above = next.checked_sub(1).map(|i| pairs[i]);
        let below = pairs.get(next).copied();
        let near = [above, below].into_iter().flatten();
        let near = near.min_by_key(|(old, _)| old.abs_diff(line));
        let guess = near.map_or(line, |(old, new)| (new + line).saturating_sub(old));
        let last = below.map_or(now.len() - 1, |(_, new)| new);
        let first = above.map_or(0, |(_, new)| new + 1);
        let text = self.known.get(at).filter(|known| known.0 == self.line);
        let same = (first..=last).filter(|to| text.is_some_and(|(_, text)| now[*to] == *text));
        let same = same.min_by_key(|to| to.abs_diff(guess));
        let to = same.unwrap_or(guess.clamp(first.min(last), last));
        (to + 1, same.is_some() || text.is_none())
    }
}

/// The lines that no other is like, each after its place.
fn once<'a>(lines: impl Iterator<Item = (usize, &'a str)>) -> (Vec<usize>, Vec<&'a str>) {
    let lines: Vec<_> = lines.collect();
    let mut count = HashMap::new();
    for (_, text) in &lines {
        *count.entry(*text).or_insert(0) += 1;
    }
    lines.into_iter().filter(|l| count[l.1] == 1).unzip()
}

impl DiffView {
    /// Offers the editor if the new side of `source` is the file on disk, and a text file.
    pub(crate) fn editable(&mut self, source: &Source) {
        let fixed = fixed(source);
        self.edits.on_disk = fixed.is_none();
        self.edits.refused = fixed.or_else(|| self.unfit());
    }

    /// Why the patch itself leaves nothing to edit.
    fn unfit(&self) -> Option<&'static str> {
        let mut lines = false;
        let mut why = None;
        for (line, kind) in self.text.lines().zip(&self.lines) {
            lines |= *kind == Line::Hunk;
            if *kind != Line::Meta {
                continue;
            }
            if line.starts_with("diff --cc ") || line.starts_with("diff --combined ") {
                return Some(CONFLICT);
            }
            if line.starts_with("Binary files ") || line.starts_with("GIT binary patch") {
                return Some("This is not a text file.");
            }
            // A changed type is a deletion and then a new file: what comes last counts.
            if line.starts_with("deleted file mode ") {
                why = Some("This file is deleted.");
            } else if (["new file mode ", "new mode ", "index "].iter())
                .any(|start| line.starts_with(start))
                && let Some((_, mode)) = line.rsplit_once(' ')
                && mode.len() == 6
            {
                why = match mode {
                    "120000" => Some("This is a link, not a file."),
                    "160000" => Some(SUBMODULE),
                    _ => None,
                };
            }
        }
        why.or((!lines).then_some(NO_LINES))
    }

    /// Whether every line gets its button.
    pub(super) fn edits_lines(&self) -> bool {
        self.notes && self.edits.refused.is_none()
    }

    /// The line asked for since the last frame. The header stands for the change last gone to,
    /// or else for the first one.
    pub(crate) fn take_edit(&mut self, ctx: &Context) -> Option<Edit> {
        let asked = self.editing.take()?;
        if let Some(why) = self.edits.refused {
            toast::info(ctx, why);
            return None;
        }
        let (header, path, ..) = self.files.first()?;
        let line = |at| Some(locate(&self.text, &self.lines, at, Some(path))?.1);
        let line = if asked == *header {
            let first = || {
                let shown = self.projection.next(None, true).map(|change| change.0);
                // Changed spaces alone can be left out of what is shown.
                line(shown.or_else(|| super::changes(&self.lines).first().copied())?)
            };
            self.at.and_then(line).or_else(first)?
        } else {
            line(asked)?
        };
        Some(Edit {
            path: path.clone(),
            line: line as usize,
            known: ranges::numbered(&self.text, &self.lines, &self.files),
        })
    }
}

/// Enter goes on in the editor with the change that F7 went to, read as that key is. Called in
/// every frame: a field above that the same Enter ends has given up the keyboard by now.
pub(super) fn pressed(ui: &egui::Ui, active: bool) -> bool {
    let free = ui.memory(|memory| memory.focused().is_none() && memory.top_modal_layer().is_none())
        && !egui::Popup::is_any_open(ui.ctx());
    let (id, frame) = (ui.id().with("enter-edits"), ui.ctx().cumulative_frame_nr());
    let before = ui.data(|data| data.get_temp::<u64>(id));
    if free {
        ui.data_mut(|data| data.insert_temp(id, frame));
    }
    active
        && free
        && before.is_some_and(|before| before + 1 == frame)
        && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter))
}

#[cfg(test)]
mod tests;
