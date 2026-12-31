//! Go to Definition and the `#name` mode of Go to File share a cancellable,
//! in-memory declaration list. It lives for one visit to the palette.
mod index;
mod parse;

use super::{
    Desktop, Job, Latest, QuickOpen, Wanted,
    controls::{self, PaletteRow},
    fold,
};
use crate::{
    document::Document,
    explorer::Explorer,
    terminal::{Source, SourcePosition},
    toast,
};
use eframe::egui::{self, Context, Id, TextEdit, text::CCursorRange, text_edit::TextEditOutput};
use index::{Index, Scan};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

#[derive(Clone, Debug)]
struct Symbol {
    path: Arc<PathBuf>,
    name: String,
    kind: &'static str,
    line: usize,
    column: usize,
}

impl Symbol {
    fn source(&self) -> Source {
        Source {
            path: (*self.path).clone(),
            position: SourcePosition::from_one_based(self.line, Some(self.column)),
        }
    }

    fn row(&self) -> PaletteRow {
        let path = crate::slash_path(&self.path);
        PaletteRow {
            section: Some("Symbols"),
            tag: Some(self.kind),
            key: Some(Id::new((&self.path, self.line, self.column, &self.name))),
            ..PaletteRow::new(&self.name, format!("{path}:{}:{}", self.line, self.column))
        }
    }
}

/// A specific reference, as opposed to a workspace-wide search by name.
struct Call {
    path: PathBuf,
    byte: usize,
    caret: bool,
}

const ROWS: usize = 50;

#[derive(Default)]
struct Matches {
    rows: Vec<Symbol>,
    more: usize,
}

impl Index {
    fn best(&self, query: &str, from: Option<&Path>, wanted: &Wanted) -> Matches {
        let query = fold(query.trim());
        let mut matches = vec![];
        for (i, symbol) in self.symbols.iter().enumerate() {
            if !wanted.still() {
                break;
            }
            let name = fold(&symbol.name);
            let rank = if name == query || query.is_empty() {
                0
            } else if name.starts_with(&query) {
                1
            } else if name.contains(&query) {
                2
            } else {
                let mut letters = name.chars();
                if !query.chars().all(|c| letters.any(|letter| letter == c)) {
                    continue;
                }
                3
            };
            let file = symbol.path.as_path();
            let other = Some(file) != from;
            let far = file.parent() != from.and_then(Path::parent);
            matches.push((
                rank,
                other,
                far,
                name.len(),
                &symbol.name,
                file,
                symbol.line,
                i,
            ));
        }
        let more = matches.len().saturating_sub(ROWS);
        if more > 0 {
            matches.select_nth_unstable(ROWS);
            matches.truncate(ROWS);
        }
        matches.sort_unstable();
        let rows = matches
            .into_iter()
            .map(|(.., i)| self.symbols[i].clone())
            .collect();
        Matches { rows, more }
    }
}

struct Worker {
    job: Job<Index>,
    _keep: Arc<()>,
    until: Instant,
}

pub(super) struct Symbols {
    worker: Option<Worker>,
    index: Option<Arc<Index>>,
    failed: Option<String>,
    shown: Latest<String, Matches>,
    /// A definition lookup becomes an ordinary symbol search as soon as the user types.
    exact_query: Option<String>,
    from: Option<Source>,
    /// A file can be reloaded by its watcher while the palette is open.
    buffers: Vec<(u64, u64)>,
}

impl Symbols {
    fn start(ctx: &Context, explorer: &Explorer, call: Option<Call>, from: Option<Source>) -> Self {
        let (keep, wanted) = Wanted::new();
        let until = Instant::now() + index::TIME;
        let exact_query = call.is_some().then(|| "#".to_owned());
        let scan = Scan::new(explorer, call);
        let job = Job::on(ctx, &explorer.path, move || scan.run(&wanted, until));
        Self {
            worker: Some(Worker {
                job,
                _keep: keep,
                until,
            }),
            index: None,
            failed: None,
            shown: Latest::default(),
            exact_query,
            from,
            buffers: Self::versions(explorer).collect(),
        }
    }

    fn versions(explorer: &Explorer) -> impl Iterator<Item = (u64, u64)> {
        explorer
            .documents
            .iter()
            .map(|doc| (doc.id, doc.text.stamp()))
    }

    fn poll(&mut self, ctx: &Context, query: &mut String) {
        let Some(worker) = &self.worker else { return };
        let result = match worker.job.poll() {
            Some(result) => result,
            None if Instant::now() >= worker.until => {
                Err(io::Error::other("Symbol search timed out."))
            }
            None => {
                ctx.request_repaint_after(worker.until.saturating_duration_since(Instant::now()));
                return;
            }
        };
        self.worker = None;
        match result {
            Ok(index) => {
                if let Some(name) = &index.exact {
                    query.push_str(name);
                    self.exact_query = Some(query.clone());
                    let field = Id::new("quick-open").with("query");
                    if let Some(mut state) = TextEdit::load_state(ctx, field) {
                        let end = egui::text::CCursor::new(query.chars().count());
                        state.cursor.set_char_range(Some(CCursorRange::one(end)));
                        state.store(ctx, field);
                    }
                }
                self.index = Some(Arc::new(index));
            }
            Err(error) => self.failed = Some(error.to_string()),
        }
    }

    fn changed(&self, query: &str) -> bool {
        !query.starts_with('#') || self.exact_query.as_ref().is_some_and(|q| q != query)
    }

    fn empty(&self, query: &str) -> &str {
        if let Some(why) = &self.failed {
            why
        } else if query.len() > super::MAX_NAME_BYTES {
            "Type a shorter name."
        } else if self.shown.known().is_none_or(|(asked, _)| asked != query) {
            "Searching symbols…"
        } else if self.exact_query.is_some() {
            "No definition found in this workspace."
        } else {
            "No symbol matches."
        }
    }

    fn rows(&mut self, ctx: &Context, query: &str) -> Vec<PaletteRow> {
        let Some(index) = &self.index else {
            return vec![];
        };
        if self.changed(query) || query.len() > super::MAX_NAME_BYTES {
            return vec![];
        }
        // Keep only answers to the current text, including on an Enter with the last letter.
        let current = self.shown.ask(ctx, query.to_owned(), false, || {
            let index = index.clone();
            let name = query[1..].to_owned();
            let from = self.from.as_ref().map(|f| f.path.clone());
            move |wanted: &Wanted| index.best(&name, from.as_deref(), wanted)
        });
        let Some((_, found)) = self.shown.known().filter(|_| current) else {
            return vec![];
        };
        let mut rows: Vec<_> = found.rows.iter().map(Symbol::row).collect();
        if found.more > 0 {
            rows.push(PaletteRow::new(
                format!("{} more matches", found.more),
                "Type more to narrow the list",
            ));
        }
        if index.partial {
            rows.push(PaletteRow::new(
                "Some files were skipped",
                "Search reached a limit or could not read a file",
            ));
        }
        rows
    }

    fn chosen(&self, query: &str, clicked: Option<usize>) -> Option<Source> {
        let (_, found) = self.shown.known().filter(|(asked, _)| asked == query)?;
        let unique =
            self.exact_query.is_some() && found.rows.len() == 1 && !self.index.as_ref()?.partial;
        let at = clicked.or_else(|| unique.then_some(0))?;
        Some(found.rows.get(at)?.source())
    }
}

pub(crate) fn supported(doc: &Document) -> bool {
    !doc.read_only
        && doc.text.len() <= index::FILE
        && index::allowed(&doc.path)
        && doc.real.as_ref().is_none_or(|path| *path == doc.path)
}

/// The click and the menu name the field and its exact revision, including in split editors.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Click {
    pub field: Id,
    pub stamp: u64,
    pub character: usize,
    pub caret: bool,
}

fn pending() -> Id {
    Id::new("go-to-definition")
}

pub(crate) fn request(ctx: &Context, click: Click) {
    ctx.data_mut(|d| d.insert_temp(pending(), Some(click)));
    ctx.request_repaint();
}

/// The text field places its cursor at the nearer edge. Follow the character
/// under the pointer even when its nearer edge is just after the last letter.
pub(crate) fn character(galley: &egui::Galley, pos: egui::Vec2) -> Option<usize> {
    let cursor = galley.cursor_from_pos(pos);
    let layout = galley.layout_from_cursor(cursor);
    let row = galley.rows.get(layout.row)?;
    if !row.rect().contains(pos.to_pos2()) {
        return None;
    }
    let before = usize::from(pos.x < row.pos.x + row.x_offset(layout.column));
    let glyph = row.glyphs.get(layout.column.checked_sub(before)?)?;
    let c = glyph.chr;
    if c.is_whitespace() || c.is_ascii_punctuation() && !matches!(c, '_' | '$' | '#') {
        return None;
    }
    cursor.index.checked_sub(before)
}

pub(crate) fn click(output: &TextEditOutput, stamp: u64) {
    let field = &output.response;
    let ctx = &field.ctx;
    let command = |m: egui::Modifiers| {
        let primary = if cfg!(target_os = "macos") {
            m.command && !m.ctrl
        } else {
            m.command || m.ctrl
        };
        primary && !m.alt && !m.shift
    };
    if !field.hovered() {
        return;
    }
    let clicked = field.clicked_by(egui::PointerButton::Primary)
        && ctx.input(|input| input.events.iter().any(|event| matches!(event,
            egui::Event::PointerButton { button: egui::PointerButton::Primary, pressed: false, modifiers, .. }
                if command(*modifiers))));
    if !clicked && !ctx.input(|input| command(input.modifiers)) {
        return;
    }
    if let Some(pos) = ctx
        .pointer_interact_pos()
        .filter(|p| output.text_clip_rect.contains(*p))
        && let Some(character) = character(&output.galley, pos - output.galley_pos)
    {
        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
        if clicked {
            request(
                ctx,
                Click {
                    field: field.id,
                    stamp,
                    character,
                    caret: false,
                },
            );
        }
    }
}

fn recovered_id(explorer: &Explorer, path: &Path) -> Option<u64> {
    explorer
        .documents
        .iter()
        .find(|doc| doc.path == path && doc.recovered_source())
        .map(|doc| doc.id)
}

impl Desktop {
    fn symbol_origin(&self, ctx: &Context, click: Option<Click>) -> Option<(Call, Source)> {
        let (path, id) = self.front_editor()?;
        let doc = self
            .explorer
            .as_ref()?
            .documents
            .iter()
            .find(|doc| doc.path == path)?;
        let field = id.with("source");
        let character = if let Some(click) = click {
            if click.stamp != doc.text.stamp() || field != click.field {
                return None;
            }
            click.character
        } else {
            let range = TextEdit::load_state(ctx, field)?.cursor.char_range()?;
            range.sorted_cursors()[0].index
        };
        let byte = doc
            .text
            .char_indices()
            .nth(character)
            .map_or(doc.text.len(), |(at, _)| at);
        let before = &doc.text[..byte];
        let line = before.matches('\n').count() + 1;
        let column = before.rsplit('\n').next()?.chars().count() + 1;
        let source = Source {
            path: path.to_owned(),
            position: SourcePosition::from_one_based(line, Some(column)),
        };
        let call = Call {
            path: path.to_owned(),
            byte,
            caret: click.is_none_or(|c| c.caret),
        };
        Some((call, source))
    }

    pub(crate) fn definition(&mut self, ctx: &Context, click: Option<Click>) {
        if self.quick_open.is_some() || self.next.is_some() {
            return;
        }
        let Some(explorer) = &self.explorer else {
            return;
        };
        let Some((call, from)) = self.symbol_origin(ctx, click) else {
            toast::info(ctx, "Place the cursor on a name in code.");
            return;
        };
        let mut palette = QuickOpen::start(explorer.path.clone(), vec![]);
        palette.query.push('#');
        palette.symbols = Some(Box::new(Symbols::start(
            ctx,
            explorer,
            Some(call),
            Some(from),
        )));
        self.quick_open = Some(palette);
        ctx.request_repaint();
    }

    pub(crate) fn symbol_back(&mut self) {
        if let Some((from, recovery)) = self.symbol_history.pop() {
            if let Some(expected) = recovery
                && self
                    .explorer
                    .as_ref()
                    .and_then(|e| recovered_id(e, &from.path))
                    != Some(expected)
            {
                self.error = Some("The original recovery tab is no longer open.".into());
                return;
            }
            self.search.chosen = None;
            self.request_symbol_file(from);
        }
    }

    pub(super) fn symbol_palette(&mut self, ctx: &Context) -> bool {
        if let Some(click) = ctx.data_mut(|d| d.remove_temp::<Option<Click>>(pending()).flatten()) {
            self.definition(ctx, Some(click));
        }
        let Some(palette) = &self.quick_open else {
            return false;
        };
        if !palette.query.starts_with('#') {
            return false;
        }
        let Some(explorer) = &self.explorer else {
            self.quick_open = None;
            toast::info(ctx, "Open a workspace to search symbols.");
            return true;
        };
        let stale = palette
            .symbols
            .as_ref()
            .is_some_and(|s| !Symbols::versions(explorer).eq(s.buffers.iter().copied()));
        if stale
            && palette
                .symbols
                .as_ref()
                .is_some_and(|s| s.exact_query.is_some())
        {
            self.quick_open = None;
            toast::info(ctx, "An open file changed. Try Go to Definition again.");
            return true;
        }
        if stale || palette.symbols.is_none() {
            let from = self.symbol_origin(ctx, None).map(|(_, source)| source);
            let symbols = Symbols::start(ctx, explorer, None, from);
            self.quick_open.as_mut().unwrap().symbols = Some(Box::new(symbols));
        }
        let palette = self.quick_open.as_mut().unwrap();
        let symbols = palette.symbols.as_mut().unwrap();
        let query = &mut palette.query;
        symbols.poll(ctx, query);
        let empty = symbols.empty(query).to_owned();
        let (clicked, closed) = controls::palette(
            ctx,
            "quick-open",
            "Go to symbol",
            &empty,
            None,
            query,
            |ui, field| ui.add(field),
            |query| symbols.rows(ctx, query),
        );
        if closed {
            self.quick_open = None;
        } else if symbols.changed(query) {
            palette.symbols = None;
            ctx.request_repaint();
        } else if let Some(source) = symbols.chosen(query, clicked) {
            if let Some(from) = symbols.from.take().filter(|from| *from != source) {
                if self.symbol_history.len() == 64 {
                    self.symbol_history.remove(0);
                }
                let recovery = recovered_id(explorer, &from.path);
                self.symbol_history.push((from, recovery));
            }
            self.quick_open = None;
            self.search.chosen = None;
            self.request_symbol_file(source);
        }
        true
    }
}

#[cfg(test)]
mod tests;
