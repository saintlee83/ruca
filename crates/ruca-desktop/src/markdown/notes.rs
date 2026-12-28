//! `[[Note]]`, a link to another Markdown file of the workspace by its name, as Orca reads it:
//! `[[name]]`, `[[folder/name]]` or `[[name#Heading|other text]]`.
//!
//! The document can be anyone's. A name leads only to a file that was found in the workspace,
//! never to a path or an address written in it.

pub(crate) mod moved;

use super::{Event, Tag, TagEnd, html};
use crate::{search::fold, theme};
use eframe::egui::{self, Ui, text::LayoutJob};
use pulldown_cmark::LinkType;
use std::{
    collections::HashMap,
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};
use unicode_normalization::UnicodeNormalization;

/// Before the target of a link to a note, so that it is not taken for a file or an address.
const SCHEME: &str = "ruca-note:";
/// Nobody writes a longer name, and each is looked up whenever its document is drawn.
pub(crate) const MAX_TARGET: usize = 2 * 1024;

const MISSING: &str = "Document not found";
const SEVERAL: &str = "Document link is ambiguous. Put the folder before the name.";

/// `name`, which is in small letters, without its ending if that is one of Markdown.
fn without_kind(name: &str) -> Option<&str> {
    let kinds = [".markdown", ".mdx", ".md"];
    kinds.iter().find_map(|kind| name.strip_suffix(kind))
}

/// What a link of a document leads to if it is one to a note.
pub(crate) fn target(href: &str) -> Option<&str> {
    href.strip_prefix(SCHEME)
}

/// A target and the text shown for it, from what stands between the brackets.
fn parse(inner: &str) -> Option<(&str, &str)> {
    let (target, label) = inner.split_once('|').unwrap_or((inner, inner));
    let (target, label) = (target.trim(), label.trim());
    let whole = !target.is_empty() && !label.is_empty() && target.len() <= MAX_TARGET;
    whole.then_some((target, label))
}

/// The heading in what follows the name of a note. A target that is nothing else leads to one of
/// its own document.
pub(crate) fn heading(rest: &str) -> Option<&str> {
    let heading = rest.strip_prefix('#')?.trim();
    (!heading.is_empty()).then_some(heading)
}

/// Is told the target of each link, and asks where a part of that stands in the document.
type Each<'f> = dyn FnMut(&str, &dyn Fn(Range<usize>) -> Range<usize>) + 'f;

/// The next `[[…]]` of `line` from `from` on, brackets and all.
fn next(line: &str, mut from: usize) -> Option<Range<usize>> {
    loop {
        let start = from + line[from..].find("[[")?;
        let inner = &line[start + 2..];
        let end = inner.find(['[', ']', '\n', '\r'])?;
        if inner[end..].starts_with("]]") {
            return Some(start..start + end + 4);
        }
        from = start + 1;
    }
}

/// Moves `run`, text of the document in the pieces the parser made of it, to `out` with its links
/// to notes, or just their labels if not `linked`.
fn settle<'a>(
    source: &str,
    run: &mut html::Events<'a>,
    linked: bool,
    out: &mut html::Events<'a>,
    each: &mut Each,
) {
    let (mut text, mut ends) = (String::new(), vec![]);
    for (part, _) in run.iter() {
        if let Event::Text(part) = part {
            text.push_str(part);
        }
        ends.push(text.len());
    }
    // The place in the document of a byte of the text, and of the end of that byte.
    let written = |at: usize| {
        let part = ends.partition_point(|end| *end <= at);
        let Some((_, place)) = run.get(part) else {
            let end = run.last().map_or(0, |(_, place)| place.end);
            return end..end;
        };
        let start = part.checked_sub(1).map_or(0, |before| ends[before]);
        // An entity is not as long as what it stands for.
        if ends[part] - start != place.len() {
            return place.clone();
        }
        let at = place.start + at - start;
        at..at + 1
    };
    let place = |at: usize| written(at).start;
    let escaped = |at: usize| {
        let before = &source[..place(at)];
        let slashes = before.len() - before.trim_end_matches('\\').len();
        slashes % 2 == 1
    };
    let piece = |range: Range<usize>| {
        let part = Event::Text(text[range.clone()].to_owned().into());
        (part, place(range.start)..place(range.end))
    };
    let (mut from, mut done, mut found) = (0, 0, vec![]);
    while let Some(link) = next(&text, from) {
        from = link.start + 1;
        let brackets = [link.start, link.start + 1, link.end - 2, link.end - 1];
        let Some((target, label)) = parse(&text[link.start + 2..link.end - 2]) else {
            continue;
        };
        if brackets.into_iter().any(escaped) {
            continue;
        }
        let inner = &text[link.start + 2..link.end - 2];
        let start = link.start + 2 + inner.len() - inner.trim_start().len();
        each(target, &|part| {
            let (first, last) = (start + part.start, start + part.end.saturating_sub(1));
            // A backslash before the first belongs to it.
            place(first) - usize::from(escaped(first))..written(last).end
        });
        if done < link.start {
            found.push(piece(done..link.start));
        }
        let at = place(link.start)..place(link.end);
        let start = Tag::Link {
            link_type: LinkType::Inline,
            dest_url: format!("{SCHEME}{target}").into(),
            title: "".into(),
            id: "".into(),
        };
        let label = Event::Text(label.to_owned().into());
        if linked {
            found.push((Event::Start(start), at.clone()));
            found.push((label, at.clone()));
            found.push((Event::End(TagEnd::Link), at));
        } else {
            found.push((label, at));
        }
        (from, done) = (link.end, link.end);
    }
    if found.is_empty() {
        out.append(run);
        return;
    }
    if done < text.len() {
        found.push(piece(done..text.len()));
    }
    out.append(&mut found);
    run.clear();
}

/// The events of `source` with a link for each `[[…]]` in its text: not in code, in another
/// link or in what stands for a picture.
pub(super) fn shape<'a>(source: &str, events: html::Events<'a>, linked: bool) -> html::Events<'a> {
    shape_and_tell(source, events, linked, &mut |_, _| {})
}

/// Where the links to notes stand in a document, brackets and all.
pub(crate) fn places(text: &str) -> Vec<Range<usize>> {
    if !text.contains("[[") {
        return vec![];
    }
    let note = |event: &Event| matches!(event, Event::Start(Tag::Link { dest_url, .. }) if target(dest_url).is_some());
    let events = super::events(text).into_iter();
    let links = events.filter(|(event, _)| note(event));
    links.map(|(_, place)| place).collect()
}

fn shape_and_tell<'a>(
    source: &str,
    events: html::Events<'a>,
    linked: bool,
    each: &mut Each,
) -> html::Events<'a> {
    if !source.contains("[[") {
        return events;
    }
    let mut out = Vec::with_capacity(events.len());
    let (mut run, mut inside) = (vec![], 0);
    for (event, place) in events {
        if inside == 0 && matches!(event, Event::Text(_)) {
            run.push((event, place));
            continue;
        }
        settle(source, &mut run, linked, &mut out, each);
        match &event {
            Event::Start(Tag::Link { .. } | Tag::Image { .. } | Tag::CodeBlock(_)) => inside += 1,
            Event::End(TagEnd::Link | TagEnd::Image | TagEnd::CodeBlock) => inside -= 1,
            _ => {}
        }
        out.push((event, place));
    }
    settle(source, &mut run, linked, &mut out, each);
    out
}

pub(crate) struct Note {
    pub path: PathBuf,
    /// The path with `/` between its folders, also on Windows.
    pub shown: String,
    /// Where the name begins and ends in `shown`, without what tells it is Markdown.
    name: Range<usize>,
    /// What is looked through for a name being typed, and where the file's own begins in it.
    folded: (String, usize),
}

impl Note {
    pub fn name(&self) -> &str {
        &self.shown[self.name.clone()]
    }

    fn stem(&self) -> &str {
        &self.shown[..self.name.end]
    }

    fn file(&self) -> &str {
        &self.shown[self.name.start..]
    }
}

/// A path as typed on a keyboard: macOS can have names decomposed, and this is written into
/// documents.
fn shown(path: &Path) -> String {
    crate::slash_path(path).nfc().collect()
}

/// The Markdown files of a workspace, by each name a link can have for them.
#[derive(Default)]
pub(crate) struct Notes {
    list: Vec<Note>,
    /// By the path, by the path without its extension and by the name alone.
    known: [HashMap<String, Vec<usize>>; 3],
}

impl Notes {
    pub fn new(files: Vec<PathBuf>) -> Self {
        let mut notes = Self::default();
        for path in files {
            // The syntax has no way to write these.
            let unwritable = |c: char| c.is_control() || matches!(c, '[' | ']' | '|');
            if path.to_str().is_none_or(|path| path.contains(unwritable)) {
                continue;
            }
            let shown = shown(&path);
            let start = shown.rfind('/').map_or(0, |slash| slash + 1);
            let end = shown.rfind('.').unwrap_or(shown.len()).max(start);
            let stem = fold(&shown[..end]);
            let name = stem.rfind('/').map_or(0, |slash| slash + 1);
            let at = notes.list.len();
            for (known, key) in
                notes
                    .known
                    .iter_mut()
                    .zip([fold(&shown), stem.clone(), stem[name..].to_owned()])
            {
                known.entry(key).or_default().push(at);
            }
            notes.list.push(Note {
                path,
                shown,
                name: start..end,
                folded: (stem, name),
            });
        }
        notes
    }

    pub fn get(&self, at: usize) -> &Note {
        &self.list[at]
    }

    /// The note called `name`, if there is one, or why it is not clear which. As in Orca, another
    /// ending of Markdown leads there too.
    fn named(&self, name: &str) -> Option<Result<usize, &'static str>> {
        let mut name = name.trim();
        while let Some(rest) = name.strip_prefix("./") {
            name = rest;
        }
        let key = fold(name);
        let [paths, stems, names] = &self.known;
        let found = paths.get(&key).or_else(|| stems.get(&key));
        let found = found.or_else(|| stems.get(without_kind(&key)?));
        let found = found.or_else(|| names.get(&key));
        let found = found.or_else(|| names.get(without_kind(&key)?))?;
        let exact = |at: &&usize| {
            let note = &self.list[**at];
            [&note.shown, note.stem(), note.name(), note.file()].contains(&name)
        };
        let mut exact = found.iter().filter(exact);
        Some(match (found.as_slice(), exact.next(), exact.next()) {
            ([one], ..) | (_, Some(one), None) => Ok(*one),
            _ => Err(SEVERAL),
        })
    }

    /// The note a link leads to and the heading in it, or why it leads nowhere.
    pub fn find<'t>(&self, target: &'t str) -> Result<(&Note, Option<&'t str>), &'static str> {
        let (at, name) = self.lead(target)?;
        Ok((&self.list[at], heading(&target[name..])))
    }

    /// The same as the note's place in the list, and how much of the target is its name.
    fn lead(&self, target: &str) -> Result<(usize, usize), &'static str> {
        if target.len() > MAX_TARGET {
            return Err(MISSING);
        }
        // A name can hold a `#` itself.
        let hashes = [Some(target.len()), target.rfind('#'), target.find('#')];
        for end in hashes.into_iter().flatten() {
            let name = &target[..end];
            let windows = name.contains('\\').then(|| name.replace('\\', "/"));
            let found = self.named(name).or_else(|| self.named(windows.as_deref()?));
            if let Some(found) = found {
                return found.map(|at| (at, end));
            }
        }
        Err(MISSING)
    }

    /// The note whose heading is being typed, and what is typed of that.
    pub fn headed<'t>(&self, typed: &'t str) -> Option<(&Note, &'t str)> {
        let hashes = [typed.rfind('#'), typed.find('#')];
        hashes.into_iter().flatten().find_map(|end| {
            let (at, name) = self.lead(&typed[..end]).ok()?;
            (name == end).then(|| (&self.list[at], &typed[end + 1..]))
        })
    }

    /// The `limit` best notes for a name of which `typed` is written, best first, and how many
    /// there are in all: those whose name begins with it, then those that hold it, and last
    /// those in a folder that does.
    pub fn offer(&self, typed: &str, limit: usize) -> (Vec<usize>, usize) {
        let typed = fold(typed.trim());
        let rank = |(whole, name): &(String, usize)| match whole[*name..].find(&typed) {
            Some(0) => Some(0),
            Some(_) => Some(1),
            None => whole.contains(&typed).then_some(2),
        };
        let mut found: Vec<_> = (0..)
            .zip(&self.list)
            .filter_map(|(at, note)| Some((rank(&note.folded)?, note.shown.len(), &note.shown, at)))
            .collect();
        let total = found.len();
        if limit < total {
            found.select_nth_unstable(limit);
            found.truncate(limit);
        }
        found.sort_unstable();
        (found.into_iter().map(|(.., at)| at).collect(), total)
    }

    /// The shortest target that leads to this note and to no other.
    pub fn link(&self, at: usize) -> &str {
        self.like("", at, "").unwrap_or(&self.list[at].shown)
    }

    /// The name of a note for a link that goes on with `rest`, with the folder and the ending if
    /// `name` has them. None if none of its names leads there.
    fn like(&self, name: &str, at: usize, rest: &str) -> Option<&str> {
        let note = &self.list[at];
        let name = name.trim_start_matches("./");
        let (stem, whole) = (note.stem(), note.shown.as_str());
        let tries = match (name.contains(['/', '\\']), without_kind(&fold(name))) {
            (true, Some(_)) => [whole; 3],
            (true, None) => [stem, whole, whole],
            (false, Some(_)) => [note.file(), whole, whole],
            (false, None) => [note.name(), stem, whole],
        };
        tries.into_iter().find(|name| {
            // Orca takes what follows a `#` for a heading unless the extension is there.
            let clear = !name.contains('#') || without_kind(&fold(name)).is_some();
            clear && self.leads(name, rest, at)
        })
    }

    /// Whether a link with this name leads to the note `at` when it goes on with `rest`.
    fn leads(&self, name: &str, rest: &str, at: usize) -> bool {
        let target = format!("{name}{rest}");
        let found = self.lead(&target);
        found.is_ok_and(|(found, end)| found == at && target[..end].trim_end() == name)
    }

    fn at(&self, path: &Path) -> Option<usize> {
        let same = self.known[0].get(&fold(&shown(path)))?;
        same.iter().copied().find(|at| self.list[*at].path == path)
    }
}

/// `target` as it is written between the brackets: with a backslash before what Markdown would
/// take for its own.
pub(crate) fn written(target: &str) -> String {
    // Written twice: one `*` alone means nothing, but the next link can have another.
    if moved::read(&format!("{target}]] [[{target}")) == target {
        return target.to_owned();
    }
    let own = |c| "\\`*_~<&^".contains(c);
    let escaped = |c| own(c).then_some('\\').into_iter().chain([c]);
    target.chars().flat_map(escaped).collect()
}

/// A heading of a note, for the list of them.
pub(crate) struct Heading {
    pub title: String,
    pub level: usize,
    /// What a link has behind its `#` to lead there.
    pub name: String,
}

pub(crate) fn headings(text: &str) -> Vec<Heading> {
    let (_, body) = super::split_front_matter(text);
    let headings = super::headings(&super::events(body))
        .into_iter()
        .map(|heading| {
            let title: String = heading.title.nfc().collect();
            // The syntax has no way to write these, and a link does not need them.
            let unwritable = |c: char| c.is_control() || matches!(c, '[' | ']' | '|' | '\\');
            let number = &heading.anchor[super::anchor(&title).len()..];
            let name = format!("{}{number}", title.replace(unwritable, "").trim());
            let same = super::anchor(&name) == heading.anchor;
            Heading {
                title,
                level: heading.level,
                name: written(if same { &name } else { &heading.anchor }),
            }
        });
    let shown = |heading: &Heading| !heading.title.is_empty() && !heading.name.is_empty();
    headings.filter(shown).collect()
}

fn shared() -> egui::Id {
    egui::Id::new("markdown-notes")
}

/// Hands over the notes the links of the document drawn next can lead to, once they are known.
pub(crate) fn share(ctx: &egui::Context, notes: Option<Arc<Notes>>) {
    ctx.data_mut(|d| d.insert_temp(shared(), notes));
}

/// Draws a link to a note and says where it leads. Tells whether it was clicked.
pub(super) fn show(ui: &mut Ui, target: &str, label: LayoutJob) -> bool {
    let notes = ui.data(|d| d.get_temp::<Option<Arc<Notes>>>(shared()));
    let found = notes.flatten().map(|notes| match notes.find(target) {
        Ok((note, _)) => Ok(note.shown.clone()),
        Err(_) if heading(target).is_some() => Ok("A heading of this document".to_owned()),
        Err(why) => Err(why),
    });
    let ink = ui.visuals().hyperlink_color;
    if let Some(Err(_)) = &found {
        ui.visuals_mut().hyperlink_color = theme::palette(ui.ctx()).muted_foreground;
    }
    let link = ui.link(label).on_hover_text(match &found {
        Some(Ok(path)) => path.as_str(),
        Some(Err(why)) => why,
        None => target,
    });
    ui.visuals_mut().hyperlink_color = ink;
    link.clicked() || link.middle_clicked()
}

#[cfg(test)]
mod tests;
