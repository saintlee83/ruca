//! The rows of the uncommitted changes and which of them are picked. There can be thousands, so
//! they are made once for each status, filter and fold, and not in each frame.
use super::*;

/// One section of them.
pub(super) struct Group {
    pub title: &'static str,
    pub view: ChangeView,
    pub entries: Vec<Entry>,
    pub rows: Vec<tree::Row>,
}

/// What the rows were made from.
#[derive(PartialEq)]
struct Key {
    status: u64,
    wanted: String,
    tree: bool,
    folds: u64,
    folded: HashSet<&'static str>,
    staged_first: bool,
}

/// A change by its path and the section it is in.
type Picked = (String, ChangeView);

#[derive(Default)]
pub(super) struct Listed {
    key: Option<Key>,
    pub groups: Vec<Group>,
    /// Orca's multi-select: the changes picked, and the last one.
    pub picked: HashSet<Picked>,
    anchor: Option<Picked>,
    /// How many of those picked can be staged, and unstaged.
    pub bulk: [usize; 2],
}

#[cfg(test)]
thread_local! {
    pub(super) static BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn file(row: &tree::Row) -> Option<&String> {
    match row {
        tree::Row::File { path, .. } => Some(path),
        tree::Row::Folder(_) => None,
    }
}

impl Listed {
    /// Makes the rows anew if they are not those of this status, filter and folds.
    pub fn refresh(
        &mut self,
        (generation, status): (u64, &Status),
        filter: &str,
        (folds, tree): (&tree::Folds, bool),
        folded: &HashSet<&'static str>,
        staged_first: bool,
    ) {
        let key = Key {
            status: generation,
            wanted: filter.trim().to_lowercase(),
            tree,
            folds: folds.version,
            folded: folded.clone(),
            staged_first,
        };
        if self.key.as_ref() == Some(&key) {
            return;
        }
        #[cfg(test)]
        BUILDS.set(BUILDS.get() + 1);
        // Orca's Conflicts lead; the files in them leave the other sections.
        let group = |title, view, of: &[&[Entry]], conflicts: bool| {
            let entries: Vec<Entry> = (of.iter().copied().flatten())
                .filter(|e| e.conflict.is_some() == conflicts)
                .filter(|e| key.wanted.is_empty() || e.path.to_lowercase().contains(&key.wanted))
                .cloned()
                .collect();
            let paths: Vec<_> = entries.iter().map(|e| e.path.as_str()).collect();
            let rows = folds.rows(title, &paths, tree);
            Group {
                title,
                view,
                entries,
                rows,
            }
        };
        let (staged, unstaged) = (&status.staged[..], &status.unstaged[..]);
        self.groups = vec![
            group("Changes", ChangeView::Unstaged, &[unstaged], false),
            group("Staged changes", ChangeView::Staged, &[staged], false),
        ];
        // Orca's order puts Changes first unless the settings say otherwise.
        if staged_first {
            self.groups.reverse();
        }
        let conflicts = &[staged, unstaged];
        let conflicts = group("Conflicts", ChangeView::Unstaged, conflicts, true);
        self.groups.insert(0, conflicts);
        // What is folded away or filtered out is not meant any more.
        if !self.picked.is_empty() {
            let mut shown = HashSet::new();
            for group in (self.groups.iter()).filter(|group| !folded.contains(group.title)) {
                let files = group.rows.iter().filter_map(file);
                shown.extend(files.map(|path| (path.clone(), group.view)));
            }
            self.picked.retain(|picked| shown.contains(picked));
            self.anchor.take_if(|last| !shown.contains(last));
        }
        self.key = Some(key);
        self.count();
    }

    /// The status changed without being read again.
    pub fn forget(&mut self) {
        self.key = None;
    }

    pub fn is_empty(&self) -> bool {
        self.groups.iter().all(|group| group.entries.is_empty())
    }

    pub fn unpick(&mut self) {
        self.picked.clear();
        self.anchor = None;
        self.count();
    }

    /// Picks the file at `place` in a section's rows or lets it go, or with `run` picks all from
    /// the last one to it.
    pub fn pick(&mut self, group: usize, place: usize, run: bool) {
        let Group { view, rows, .. } = &self.groups[group];
        let Some(path) = file(&rows[place]) else {
            return;
        };
        let key = (path.clone(), *view);
        let from = self.anchor.as_ref().filter(|(_, of)| run && of == view);
        let from = from.and_then(|(from, _)| rows.iter().position(|row| file(row) == Some(from)));
        if let Some(from) = from {
            let run = rows[from.min(place)..=from.max(place)].iter();
            (self.picked).extend(run.filter_map(file).map(|path| (path.clone(), *view)));
        } else if !self.picked.remove(&key) {
            self.picked.insert(key.clone());
        }
        self.anchor = Some(key);
        self.count();
    }

    /// The next run begins at the file at `place`, which was opened.
    pub fn begin(&mut self, group: usize, place: usize) {
        self.unpick();
        let Group { view, rows, .. } = &self.groups[group];
        self.anchor = file(&rows[place]).map(|path| (path.clone(), *view));
    }

    /// The picked files of a section that can be staged or unstaged. A stage would settle a
    /// conflict, markers and all.
    pub fn chosen(&self, view: ChangeView) -> impl Iterator<Item = &Entry> {
        (self.groups.iter().filter(move |group| group.view == view))
            .flat_map(|group| &group.entries)
            .filter(|e| e.conflict.is_none() && e.target().is_some())
            .filter(move |e| self.picked.contains(&(e.path.clone(), view)))
    }

    fn count(&mut self) {
        self.bulk = if self.picked.is_empty() {
            [0; 2]
        } else {
            [ChangeView::Unstaged, ChangeView::Staged].map(|view| self.chosen(view).count())
        };
    }
}

/// How many of the `rows` from `place` on are out of view, whose room is taken in one piece. A few
/// on either side are drawn for the keyboard to go on to, and those that `stay` always are.
pub(super) fn skipped(
    ui: &mut Ui,
    rows: &[tree::Row],
    place: usize,
    stay: impl Fn(&tree::Row) -> bool,
) -> usize {
    if rows.len() <= MANY_ROWS {
        return 0;
    }
    let (from, gap) = (ui.next_widget_position(), ui.spacing().item_spacing.y);
    let (mut count, mut end) = (0, from.y);
    for row in &rows[place..] {
        let size = vec2(ui.available_width(), row.height());
        let room = Rect::from_min_size(pos2(from.x, end), size);
        if ui.is_rect_visible(room.expand2(vec2(0.0, 4.0 * size.y))) || stay(row) {
            break;
        }
        count += 1;
        end += size.y + gap;
    }
    if count > 0 {
        ui.allocate_space(vec2(ui.available_width(), end - gap - from.y));
    }
    count
}

#[cfg(test)]
mod tests;
