//! Orca's tree of changed files: in each folder its folders come first, folders with nothing
//! beside them share one row, and a click or the arrow keys fold a folder.
use super::*;
use egui::{EventFilter, Id, Key, Modifiers, Response};
use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
};

pub(super) enum Row {
    Folder(Folder),
    File {
        /// Its place in the list.
        at: usize,
        path: String,
        depth: usize,
    },
}

pub(super) struct Folder {
    pub path: String,
    /// The end of the path that the folder above does not say.
    name: String,
    depth: usize,
    /// The places of the files under it, also those further down.
    pub files: Vec<usize>,
    open: bool,
}

impl Row {
    fn depth(&self) -> usize {
        match self {
            Self::Folder(folder) => folder.depth,
            Self::File { depth, .. } => *depth,
        }
    }

    pub(super) fn height(&self) -> f32 {
        match self {
            Self::Folder(_) => 22.0,
            Self::File { .. } => 24.0,
        }
    }

    /// A deleted file can have the name of a new folder.
    fn key(&self) -> String {
        match self {
            Self::Folder(folder) => format!("{}/", folder.path),
            Self::File { path, .. } => path.clone(),
        }
    }
}

/// The first folder of `path` and what is in it. Git ends the name of a repository it does not
/// look into with a slash.
fn step(path: &str) -> Option<(&str, &str)> {
    path.split_once('/').filter(|(_, rest)| !rest.is_empty())
}

fn compare(mut a: &str, mut b: &str) -> Ordering {
    loop {
        match (step(a), step(b)) {
            (Some((x, _)), Some((y, _))) if x != y => return x.cmp(y),
            (Some((_, x)), Some((_, y))) => (a, b) = (x, y),
            (Some(_), None) => return Ordering::Less,
            (None, Some(_)) => return Ordering::Greater,
            (None, None) => return a.cmp(b),
        }
    }
}

/// How far in a row at `depth` begins, which leaves room for its name.
fn indent(rect: Rect, depth: usize) -> f32 {
    (14.0 * depth as f32).min((rect.width() - 180.0).max(0.0))
}

/// How much further in a file begins in the tree than in the list: its icon is below those of
/// the folders beside it.
pub(super) fn beside_folders(rect: Rect, depth: usize) -> f32 {
    indent(rect, depth) + 8.0
}

pub(super) fn files(count: usize) -> String {
    format!("{count} {}", if count == 1 { "file" } else { "files" })
}

#[derive(Default)]
pub(super) struct Folds {
    /// The folded folders of each section.
    closed: HashMap<String, HashSet<String>>,
    /// Another one after each folder that was folded or unfolded.
    pub version: u64,
    wanted: Option<Wanted>,
}

/// The row that Left or Right went to.
struct Wanted {
    section: String,
    key: String,
    pass: u64,
    focused: bool,
}

impl Folds {
    /// The rows of the files at `paths`: only the files unless they are shown as a `tree`.
    pub(super) fn rows(&self, section: &str, paths: &[&str], tree: bool) -> Vec<Row> {
        let mut order: Vec<usize> = (0..paths.len()).collect();
        let mut rows = Vec::with_capacity(paths.len());
        if tree {
            order.sort_by(|a, b| compare(paths[*a], paths[*b]));
            self.inside(section, paths, &order, (0, 0), &mut rows);
        } else {
            rows.extend(order.into_iter().map(|at| Row::File {
                at,
                path: paths[at].to_owned(),
                depth: 0,
            }));
        }
        rows
    }

    /// Adds the rows of the files in `order`, whose folder takes the first `from` bytes of
    /// their paths and is `depth` folders down.
    fn inside(
        &self,
        section: &str,
        paths: &[&str],
        order: &[usize],
        (from, depth): (usize, usize),
        rows: &mut Vec<Row>,
    ) {
        let closed = self.closed.get(section);
        let closed = |path: &str| closed.is_some_and(|closed| closed.contains(path));
        let mut next = 0;
        while let Some(&at) = order.get(next) {
            let path = paths[at];
            let Some((name, _)) = step(&path[from..]) else {
                rows.push(Row::File {
                    at,
                    path: path.to_owned(),
                    depth,
                });
                next += 1;
                continue;
            };
            let mut end = from + name.len();
            let mut open = !closed(&path[..end]);
            let under = |at: &usize, end: usize| paths[*at].starts_with(&path[..=end]);
            let files = order[next..].iter().copied();
            let files: Vec<_> = files.take_while(|at| under(at, end)).collect();
            next += files.len();
            // They are sorted, so what the first and the last share is of all.
            while let Some((name, _)) = step(&path[end + 1..])
                && let further = end + 1 + name.len()
                && files.last().is_some_and(|last| under(last, further))
            {
                end = further;
                open &= !closed(&path[..end]);
            }
            let here = rows.len();
            rows.push(Row::Folder(Folder {
                path: path[..end].to_owned(),
                name: path[from..end].to_owned(),
                depth,
                files: vec![],
                open,
            }));
            if open {
                self.inside(section, paths, &files, (end + 1, depth + 1), rows);
            }
            if let Row::Folder(folder) = &mut rows[here] {
                folder.files = files;
            }
        }
    }

    fn toggle(&mut self, section: &str, folder: &Folder) {
        self.version += 1;
        let closed = self.closed.entry(section.to_owned()).or_default();
        if folder.open {
            closed.insert(folder.path.clone());
            return;
        }
        // Another folder of its row may have been folded when that had one of its own.
        let above = folder.path.len() - folder.name.len();
        for (at, _) in folder.path.match_indices('/').filter(|(at, _)| *at > above) {
            closed.remove(&folder.path[..at]);
        }
        closed.remove(&folder.path);
    }

    /// Whether the keys go to this row. It has to be drawn then, or it loses the focus: the row
    /// can come in the next pass, and the list shows it only two after that.
    pub(super) fn wants(&self, ctx: &egui::Context, section: &str, row: &Row) -> bool {
        self.wanted.as_ref().is_some_and(|to| {
            to.section == section && to.pass + 2 >= ctx.cumulative_pass_nr() && to.key == row.key()
        })
    }

    /// The explorer's Left and Right for the row at `at`, drawn as `drawn`: they open and close
    /// a folder, or go into it and out of it.
    pub(super) fn keys(&mut self, section: &str, rows: &[Row], at: usize, drawn: &Response) {
        let (ctx, row) = (&drawn.ctx, &rows[at]);
        if self.wants(ctx, section, row)
            && let Some(to) = self.wanted.as_mut().filter(|to| !to.focused)
        {
            to.focused = true;
            drawn.request_focus();
            drawn.scroll_to_me_animation(None, egui::style::ScrollAnimation::none());
        }
        let folder = match row {
            Row::Folder(folder) => Some(folder),
            Row::File { .. } => None,
        };
        if !drawn.has_focus() || folder.is_none() && row.depth() == 0 {
            return;
        }
        // Else they go to whatever is beside the row.
        let filter = EventFilter {
            horizontal_arrows: true,
            ..Default::default()
        };
        ctx.memory_mut(|m| m.set_focus_lock_filter(drawn.id, filter));
        let [left, right] = [Key::ArrowLeft, Key::ArrowRight]
            .map(|key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, key)));
        let to = match folder {
            Some(folder) if left && folder.open || right && !folder.open => {
                self.toggle(section, folder);
                ctx.request_repaint();
                None
            }
            Some(_) if right => rows.get(at + 1),
            _ if left => rows[..at]
                .iter()
                .rfind(|above| matches!(above, Row::Folder(_)) && above.depth() < row.depth()),
            _ => None,
        };
        if let Some(to) = to {
            self.wanted = Some(Wanted {
                section: section.to_owned(),
                key: to.key(),
                pass: ctx.cumulative_pass_nr(),
                focused: false,
            });
            ctx.request_repaint();
        }
    }

    /// Draws the row at `at` of `rows` if it is a folder, and says where it is.
    pub(super) fn folder(
        &mut self,
        ui: &mut Ui,
        (worktree, section): (&Path, &str),
        rows: &[Row],
        at: usize,
        fill: RowFill,
    ) -> Option<Rect> {
        let Row::Folder(folder) = &rows[at] else {
            return None;
        };
        let p = theme::palette(ui.ctx());
        let id = Id::new(("changed-folder", worktree, section, &folder.path));
        let (rect, response) = controls::keyed_row(ui, id, rows[at].height(), fill, &folder.path);
        let count = files(folder.files.len());
        ui.ctx().accesskit_node_builder(id, |node| {
            node.set_expanded(folder.open);
            node.set_description(count.clone());
        });
        self.keys(section, rows, at, &response);
        if response.clicked() {
            self.toggle(section, folder);
            ui.ctx().request_repaint();
        }
        response.on_hover_text(format!("{}\n{count}", folder.path));
        let (left, middle) = (rect.left() + indent(rect, folder.depth), rect.center().y);
        let chevron = if folder.open {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        };
        for (icon, x, size) in [(chevron, 8.0, 10.0), (Icon::Folder, 22.0, 13.0)] {
            let at = Rect::from_center_size(pos2(left + x, middle), vec2(size, size));
            icons::paint(ui.painter(), at, icon, p.muted_foreground);
        }
        let mut x = left + 34.0;
        for (text, size) in [
            (&folder.name, 12.5),
            (&folder.files.len().to_string(), 11.0),
        ] {
            let room = rect.right() - 74.0 - x;
            let ink = p.muted_foreground;
            x += 8.0 + controls::text(ui, pos2(x, middle), room, text, theme::sans(size), ink);
        }
        Some(rect)
    }
}

#[cfg(test)]
pub(super) mod tests;
