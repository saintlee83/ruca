//! Monaco's Go to Line/Column of Orca's editor: a colon and a place, typed into Go to file.
use super::{Desktop, Page, Tab, find};
use crate::controls::PaletteRow;
use eframe::egui::{Context, Id};

/// What Monaco takes between a line and a column.
const BETWEEN: [char; 3] = [':', ',', '#'];

/// The line and column a query names, counted from one.
pub(crate) fn place(query: &str) -> Option<(usize, Option<usize>)> {
    let mut numbers = query.strip_prefix(':')?.split(BETWEEN).map(str::trim);
    let line = numbers.next()?.parse().ok().filter(|line| *line > 0)?;
    let column = match numbers.next() {
        None | Some("") => None,
        Some(column) => Some(column.parse().ok()?),
    };
    numbers.next().is_none().then_some((line, column))
}

/// The row for a query like `:42` or `:42:7`, or what to type for one. None is for a file.
pub(crate) fn row(text: Option<&str>, query: &str) -> Option<Result<PaletteRow, String>> {
    if !query.starts_with(':') {
        return None;
    }
    let Some(text) = text else {
        return Some(Err("Open a text editor first to go to a line.".to_owned()));
    };
    let lines = text.matches('\n').count() + 1;
    let Some((line, column)) = place(query) else {
        return Some(Err(format!(
            "Type a line number to go to (from 1 to {lines})."
        )));
    };
    let line = line.min(lines);
    let start = find::line_start(text, line);
    let columns = text[start..].split('\n').next().unwrap_or_default();
    let columns = columns.chars().count() + 1;
    let (title, detail) = if let Some(column) = column {
        let column = column.clamp(1, columns);
        let title = format!("Press 'Enter' to go to line {line} at column {column}.");
        (title, String::new())
    } else {
        let detail = if query[1..].contains(BETWEEN) {
            format!("or enter a column number (from 1 to {columns}).")
        } else {
            "or enter colon : to add a column number.".to_owned()
        };
        (format!("Press 'Enter' to go to line {line}"), detail)
    };
    Some(Ok(PaletteRow::new(title, detail)))
}

/// Where the fields of the editor `id` are found: its text, its preview and Find.
fn fields(id: Id) -> Id {
    id.with("fields")
}

pub(super) fn share_fields(ctx: &Context, id: Id, own: [Id; 5]) {
    ctx.data_mut(|d| d.insert_temp(fields(id), own));
}

/// Whether one of Find's own fields has the keyboard.
pub(super) fn in_find(ctx: &Context, id: Id) -> bool {
    let own = ctx.data(|d| d.get_temp::<[Id; 5]>(fields(id)));
    let focused = ctx.memory(|m| m.focused());
    own.zip(focused)
        .is_some_and(|(own, focused)| own[3..].contains(&focused))
}

impl Desktop {
    /// Whether the keys are the editor's: a shell and other fields have their own use of them.
    pub(super) fn line_shortcut_available(&self, ctx: &Context) -> bool {
        let (Page::Workbench, Some(root), Some(Tab::File(file))) =
            (&self.page, &self.workspace, self.front_tab())
        else {
            return false;
        };
        if self.header_rename.is_some() || eframe::egui::Popup::is_any_open(ctx) {
            return false;
        }
        let own = fields(self.benches[root].editor_id(root, file));
        ctx.memory(|m| m.focused()).is_none_or(|field| {
            ctx.data(|d| d.get_temp::<[Id; 5]>(own))
                .is_some_and(|own| own.contains(&field))
        })
    }

    /// Whether the text of the editor in front has the keyboard, or its Find bar. A rendered
    /// note is no code.
    pub(super) fn editor_has_keyboard(&self, ctx: &Context) -> bool {
        let (Page::Workbench, Some(root), Some(Tab::File(file))) =
            (&self.page, &self.workspace, self.front_tab())
        else {
            return false;
        };
        let own = fields(self.benches[root].editor_id(root, file));
        let own = ctx.data(|d| d.get_temp::<[Id; 5]>(own));
        let focused = ctx.memory(|m| m.focused());
        own.zip(focused)
            .is_some_and(|([source, _, _, query, replacement], field)| {
                [source, query, replacement].contains(&field)
            })
    }

    /// Has the editor in front show the place a query names.
    pub(crate) fn go_to_line(&self, ctx: &Context, query: &str) {
        if let (Some(root), Some(Tab::File(file))) = (&self.workspace, self.front_tab())
            && let Some((line, column)) = place(query)
            && let Some(at) = crate::terminal::SourcePosition::from_one_based(line, column)
        {
            self.go_to(ctx, root, file, at);
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_place_is_a_line_and_perhaps_a_column() {
        for (query, place) in [
            (":3", Some((3, None))),
            (":3:", Some((3, None))),
            (": 3 : 12 ", Some((3, Some(12)))),
            (":3,12", Some((3, Some(12)))),
            (":", None),
            (":0", None),
            ("::4", None),
            (":3:x", None),
            (":3:4:5", None),
        ] {
            assert_eq!(super::place(query), place, "{query}");
        }
    }
}
