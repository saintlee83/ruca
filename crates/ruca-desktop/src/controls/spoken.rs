//! What a screen reader is told of a list that is searched, and of what is being read.
//!
//! The keyboard stays in the search field while a mark goes through the rows, so no row is ever
//! focused. AccessKit's active descendant would name the marked one, but none of its adapters
//! hands that on: a live label says it instead.

use super::{say, settled};
use eframe::egui::{Id, Ui};

/// What was last said of a list, and the frame that last showed it.
#[derive(Clone, Default)]
struct Told {
    row: String,
    at: usize,
    words: String,
    frame: u64,
}

/// Says the marked `row` of `list`, the one `at` this place of `count`, once the mark has rested
/// there. As long as it stays, more or fewer rows around it are not said: they change with each
/// letter that is typed.
pub(crate) fn say_row(ui: &Ui, list: Id, row: &str, at: usize, count: usize) {
    let frame = ui.ctx().cumulative_frame_nr();
    let words = ui.data_mut(|d| {
        let told = d.get_temp_mut_or_default::<Told>(list.with("marked-row"));
        if (told.row.as_str(), told.at) != (row, at) || told.frame + 1 < frame {
            *told = Told {
                row: row.to_owned(),
                at,
                words: format!("{row}, {} of {count}", at + 1),
                frame,
            };
        }
        told.frame = frame;
        told.words.clone()
    });
    say(ui, list.with("said-row"), &words);
}

/// Whether the wait in view was said, what was said of its end, and the frame that last asked.
#[derive(Clone, Default)]
struct Wait {
    heard: bool,
    end: String,
    frame: u64,
}

/// Says what is being read, `loading`, once that has taken a moment, and then once how it ended.
/// Of a short wait nothing is said. Called in each frame that shows the one or the other.
pub(crate) fn say_loading(ui: &Ui, id: Id, loading: Option<&str>, end: &str) {
    let (id, state) = (id.with("said-loading"), id.with("loading"));
    let frame = ui.ctx().cumulative_frame_nr();
    let mut wait: Wait = ui.data(|d| d.get_temp(state)).unwrap_or_default();
    if wait.frame + 1 < frame {
        // What it said when it was last shown has nothing to do with this wait.
        wait = Wait::default();
        settled(ui, id, "");
    }
    match loading {
        Some(words) => {
            wait.end.clear();
            wait.heard = say(ui, id, words);
        }
        None => {
            if std::mem::take(&mut wait.heard) {
                end.clone_into(&mut wait.end);
            }
            say(ui, id, &wait.end);
        }
    }
    wait.frame = frame;
    ui.data_mut(|d| d.insert_temp(state, wait));
}

#[cfg(test)]
pub(crate) mod tests;
