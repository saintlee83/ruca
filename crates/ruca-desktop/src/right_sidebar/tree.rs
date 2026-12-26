//! Orca's selection and keys in the explorer's tree.
use super::steps::trash_prompt;
use super::{Desktop, HashSet, Navigation, Path, PathBuf, Ui, egui};
use egui::{Event, Key, Modifiers};

/// The rows from the top: each path, whether it is a folder, and whether that is open.
pub(super) type Order = [(PathBuf, bool, bool)];

fn at(order: &Order, path: &Path) -> Option<usize> {
    order.iter().position(|(row, ..)| row == path)
}

/// Selects what Orca does when a file is renamed: its name up to the last dot. A name that only
/// starts with one is selected whole.
pub(crate) fn select_stem(ctx: &egui::Context, field: egui::Id, name: &str) {
    use egui::text::{CCursor, CCursorRange};
    let stem = name.rfind('.').filter(|dot| *dot > 0);
    let end = name[..stem.unwrap_or(name.len())].chars().count();
    let mut state = egui::TextEdit::load_state(ctx, field).unwrap_or_default();
    let stem = CCursorRange::two(CCursor::new(0), CCursor::new(end));
    state.cursor.set_char_range(Some(stem));
    state.store(ctx, field);
}

impl Desktop {
    /// Orca's selection by click: alone, Command adding or taking one away, Shift taking the
    /// rows from where the range began, and both together adding those.
    pub(super) fn select_row(&mut self, order: &Order, path: PathBuf, held: Modifiers) {
        self.tree_keys = true;
        if held.shift
            && let Some(to) = at(order, &path)
        {
            self.select_to(order, to, held.command);
            return;
        }
        self.tree_range = None;
        self.tree_row = at(order, &path).unwrap_or_default();
        self.tree_anchor = Some(path.clone());
        if !held.command {
            self.tree_selection = vec![path];
        } else if let Some(found) = self.tree_selection.iter().position(|p| *p == path) {
            self.tree_selection.remove(found);
            // The next range begins at a row that is still picked.
            let first = self.picked_rows(order).into_iter().next();
            self.tree_range = first.map(|first| (first, path));
        } else {
            self.tree_selection.push(path);
        }
    }

    /// Picks the rows between the one where the range began and `to`: only them, or with `add`
    /// beside the others.
    fn select_to(&mut self, order: &Order, to: usize, add: bool) {
        let cursor = self.tree_anchor.as_ref();
        let range = self.tree_range.as_ref();
        let began = range.filter(|(_, end)| Some(end) == cursor);
        let from = [began.map(|(from, _)| from), cursor];
        let from = from.into_iter().flatten().find_map(|path| at(order, path));
        let from = from.unwrap_or(to);
        let rows = order[from.min(to)..=from.max(to)].iter();
        let rows = rows.map(|(path, ..)| path.clone());
        if add {
            let picked: HashSet<PathBuf> = self.tree_selection.iter().cloned().collect();
            let more = rows.filter(|path| !picked.contains(path));
            self.tree_selection.extend(more);
        } else {
            self.tree_selection = rows.collect();
        }
        self.tree_row = to;
        let to = order[to].0.clone();
        self.tree_range = Some((order[from].0.clone(), to.clone()));
        self.tree_anchor = Some(to);
    }

    /// Whether the tree takes the keys: a row was clicked, and nothing else has the keyboard.
    fn tree_takes_keys(&self, ctx: &egui::Context) -> bool {
        self.tree_keys
            // The menu bar of macOS is there for a minimized window too.
            && ctx.input(|i| i.focused)
            && (ctx.memory(|m| m.focused().is_none()) || self.search.tree_focused(ctx))
            && self.renaming_entry.is_none()
            && self.prompt.is_none()
            && ctx.memory(|m| m.top_modal_layer().is_none())
            && !egui::Popup::is_any_open(ctx)
            && !self.terminal_has_keyboard()
    }

    /// The same for the application menu, which is there while the tree is not.
    pub(crate) fn tree_has_keys(&self, ctx: &egui::Context) -> bool {
        self.tree_shown() && self.tree_takes_keys(ctx)
    }

    /// Orca's keys in the tree once a row was clicked, while nothing else has the keyboard:
    /// arrows, Home, End and the page keys move and, with Shift, select up to there; Right and
    /// Left open and close a folder, or go into it and out of it; Enter renames; Space opens;
    /// Delete moves the selection to the trash; Command-Z undoes the last rename, move or
    /// deletion, and with Shift does it again; Escape lets go of the selection. `page` is how
    /// many rows are in view.
    pub(super) fn tree_keys(&mut self, ui: &mut Ui, order: &Order, page: usize) {
        self.file_keys(ui.ctx(), order);
        if !self.tree_takes_keys(ui.ctx()) {
            return;
        }
        // A key that is held can come more than once in a frame.
        let mut moves = vec![];
        ui.input_mut(|i| {
            i.events.retain(|event| match event {
                Event::Key {
                    key:
                        key @ (Key::ArrowUp
                        | Key::ArrowDown
                        | Key::ArrowLeft
                        | Key::ArrowRight
                        | Key::Home
                        | Key::End
                        | Key::PageUp
                        | Key::PageDown),
                    pressed: true,
                    modifiers,
                    ..
                } if modifiers.matches_exact(Modifiers::NONE)
                    || modifiers.matches_exact(Modifiers::SHIFT) =>
                {
                    moves.push((*key, modifiers.shift));
                    false
                }
                _ => true,
            });
        });
        if !moves.is_empty() {
            for (key, shift) in moves {
                if !self.tree_move(order, page, key, shift) {
                    break;
                }
            }
            return;
        }
        let pressed = |ui: &mut Ui, m: Modifiers, k: Key| ui.input_mut(|i| i.consume_key(m, k));
        let shift = ui.input(|i| i.modifiers.shift);
        // Undo and Escape need no row under the cursor. Redo's keys pass for Undo's as well.
        if pressed(ui, Modifiers::COMMAND | Modifiers::SHIFT, Key::Z)
            || !cfg!(target_os = "macos") && pressed(ui, Modifiers::COMMAND, Key::Y)
        {
            self.take_step(ui.ctx(), true);
            return;
        }
        if pressed(ui, Modifiers::COMMAND, Key::Z) {
            self.take_step(ui.ctx(), false);
            return;
        }
        if pressed(ui, Modifiers::NONE, Key::Escape) {
            self.tree_selection.clear();
            self.tree_anchor = None;
            self.tree_keys = false;
            return;
        }
        // With Shift the last one is Delete workspace's.
        if (pressed(ui, Modifiers::NONE, Key::Delete)
            || !shift && pressed(ui, Modifiers::COMMAND, Key::Backspace))
            && let Some(workspace) = &self.workspace
        {
            let rows = self.picked_rows(order);
            // With all of them gone the keys go on where the first one was.
            let first = rows.first().and_then(|row| at(order, row));
            self.tree_row = first.unwrap_or(self.tree_row);
            self.prompt = trash_prompt(workspace, rows);
            return;
        }
        let cursor = self.tree_anchor.as_deref().and_then(|c| at(order, c));
        let Some((path, is_dir, _)) = cursor.map(|at| order[at].clone()) else {
            return;
        };
        if pressed(ui, Modifiers::NONE, Key::Enter) {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            self.renaming_entry = Some((path, name));
        } else if pressed(ui, Modifiers::NONE, Key::Space) {
            self.next = Some(if is_dir {
                Navigation::Directory(path)
            } else {
                Navigation::File(path)
            });
        }
    }

    /// Carries out one key that moves. Returns whether the rows are still the ones in `order`.
    fn tree_move(&mut self, order: &Order, page: usize, key: Key, shift: bool) -> bool {
        let (Some(last), Some(explorer)) = (order.len().checked_sub(1), &mut self.explorer) else {
            return false;
        };
        let cursor = self.tree_anchor.as_deref();
        let now = cursor.and_then(|cursor| at(order, cursor));
        let gone = cursor.is_some() && now.is_none();
        // The list still has to scroll to a row that was picked before it is listed, as a pasted
        // one is. It comes with the next list.
        if gone && self.tree_scroll == self.tree_anchor {
            return false;
        }
        // From a row that is gone the keys go on where it was, with the next one in its place.
        let now = now.or(gone.then_some(self.tree_row));
        let to = match (key, now) {
            (Key::Home, _) | (Key::ArrowDown | Key::PageDown, None) => 0,
            (Key::End, _) | (Key::ArrowUp | Key::PageUp, None) => last,
            (Key::ArrowDown, Some(now)) => last.min(now + usize::from(!gone)),
            (Key::ArrowUp, Some(now)) => last.min(now.saturating_sub(1)),
            (Key::PageDown, Some(now)) => last.min(now + page),
            (Key::PageUp, Some(now)) => last.min(now.saturating_sub(page)),
            _ if gone => return true,
            (Key::ArrowRight, Some(now)) => match &order[now] {
                (path, true, false) => {
                    explorer.toggle(path);
                    return false;
                }
                // The rows of a folder that is only just opening are not there yet.
                (path, true, true) => {
                    let below = order.get(now + 1);
                    let first = below.is_some_and(|(row, ..)| row.parent() == Some(path.as_path()));
                    now + usize::from(first)
                }
                _ => now,
            },
            (Key::ArrowLeft, Some(now)) => match &order[now] {
                (path, true, true) => {
                    explorer.toggle(path);
                    return false;
                }
                (path, ..) => match path.parent().and_then(|folder| at(order, folder)) {
                    Some(folder) => folder,
                    None => return true,
                },
            },
            _ => return true,
        };
        if shift {
            self.select_to(order, to, false);
        } else {
            self.tree_range = None;
            self.tree_row = to;
            self.tree_anchor = Some(order[to].0.clone());
            self.tree_selection = vec![order[to].0.clone()];
        }
        self.tree_scroll.clone_from(&self.tree_anchor);
        true
    }

    /// Orca's rows for a key: the picked ones that the tree shows, or else the one the keys are
    /// at. What is folded away with its folder is not among them.
    pub(super) fn picked_rows(&self, order: &Order) -> Vec<PathBuf> {
        let rows = order.iter().map(|(path, ..)| path);
        let selected: HashSet<&PathBuf> = self.tree_selection.iter().collect();
        let mut picked: Vec<_> = rows
            .clone()
            .filter(|path| selected.contains(path))
            .cloned()
            .collect();
        if picked.is_empty() {
            let at = rows.filter(|path| Some(*path) == self.tree_anchor.as_ref());
            picked.extend(at.cloned());
        }
        picked
    }
}

#[cfg(test)]
mod tests;
