//! The links to notes that lead nowhere, or to another note, once files have another path, and how
//! they are written to lead where they did.
use super::*;
use crate::{markdown, search};
use std::collections::BTreeSet;

const ODD: &str = "It has a link that is written in a way Ruca cannot change.";

/// Goes through the links of a Markdown file: the target of each, and where a part of that stands.
fn links(text: &str, mut each: impl FnMut(&str, &dyn Fn(Range<usize>) -> Range<usize>)) {
    // Most notes have none, and need not be parsed for it.
    if !text.contains("[[") {
        return;
    }
    let (_, body) = markdown::split_front_matter(text);
    let front = text.len() - body.len();
    let events = markdown::plain_events(body);
    shape_and_tell(body, events, true, &mut |target, place| {
        each(target, &|part| {
            let place = place(part);
            front + place.start..front + place.end
        });
    });
}

/// The target that is read from what is written between the brackets. Empty if that is no link.
pub(super) fn read(written: &str) -> String {
    let mut target = String::new();
    links(&format!("[[{written}]]"), |read, _| {
        read.clone_into(&mut target)
    });
    target
}

/// The name of a note in a link, both as they stand in the document.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Renamed {
    pub was: String,
    pub now: String,
}

/// A document with some of its links written anew, and what was changed in the order it stands.
#[derive(Debug, PartialEq)]
pub(crate) struct Anew {
    pub text: String,
    pub names: Vec<Renamed>,
}

/// Puts another name into the links that `choose` has one for. It gets the target, and how a
/// beginning of that is written, and tells how much of the target the name takes the place of.
fn write_anew<'t>(
    text: &'t str,
    mut choose: impl FnMut(&str, &dyn Fn(usize) -> &'t str) -> Option<(usize, String)>,
) -> Result<Option<Anew>, &'static str> {
    let (mut out, mut done, mut names) = (String::new(), 0, vec![]);
    let (mut expected, mut odd) = (vec![], false);
    links(text, |target, place| {
        let raw = |length: usize| text.get(place(0..length)).unwrap_or_default();
        let Some((length, now)) = choose(target, &raw) else {
            expected.push(target.to_owned());
            return;
        };
        let (at, was) = (place(0..length), raw(length));
        if at.start < done || read(was) != target[..length] {
            odd = true;
            return;
        }
        expected.push(format!("{}{}", read(&now), &target[length..]));
        out.push_str(&text[done..at.start]);
        out.push_str(&now);
        done = at.end;
        names.push(Renamed {
            was: was.to_owned(),
            now,
        });
    });
    if names.is_empty() && !odd {
        return Ok(None);
    }
    out.push_str(&text[done..]);
    // Read again, so that nothing but what was meant is another link now.
    let mut targets = vec![];
    links(&out, |target, _| targets.push(target.to_owned()));
    if odd || targets != expected {
        return Err(ODD);
    }
    Ok(Some(Anew { text: out, names }))
}

/// The text with the names as they were in the links that still have what they were changed to.
pub(crate) fn take_back(text: &str, names: &[Renamed]) -> Result<Option<Anew>, &'static str> {
    let read = names.iter().map(|name| (read(&name.now), name));
    let mut names: Vec<_> = read.collect();
    write_anew(text, |target, raw| {
        let at = names.iter().position(|(now, name)| {
            let rest = target.strip_prefix(now.as_str());
            rest.is_some_and(|rest| rest.is_empty() || rest.trim_start().starts_with('#'))
                && raw(now.len()) == name.now
        })?;
        let (now, name) = names.remove(at);
        Some((now.len(), name.was.clone()))
    })
}

/// The notes of a workspace by the names they had before some moves, and by those they have now.
pub(crate) struct Moved {
    before: Notes,
    now: Notes,
    /// The path that one has, by the one it had.
    notes: HashMap<PathBuf, PathBuf>,
}

impl Moved {
    /// `paths` are those of the notes now, and `moves` what became what, in that order. None if
    /// no note was in one.
    pub fn new(paths: &[PathBuf], moves: &[(PathBuf, PathBuf)]) -> Option<Self> {
        let mut were = paths.to_vec();
        // In this order all that is in a folder follows it, so no move looks at every note.
        let key = |path: &Path| PathBuf::from(fold(&crate::slash_path(path)));
        let keys = were.iter().zip(0..).map(|(path, at)| (key(path), at));
        let mut places: BTreeSet<(PathBuf, usize)> = keys.collect();
        for (from, to) in moves.iter().rev() {
            let top = key(to);
            let inside = places.range((top.clone(), 0)..);
            let inside = inside.take_while(|(path, _)| path.starts_with(&top));
            let mut inside: Vec<_> = inside.cloned().collect();
            // `to` can be typed in other letter case or composed another way than the disk has it.
            if inside.iter().any(|(_, at)| were[*at].starts_with(to)) {
                inside.retain(|(_, at)| were[*at].starts_with(to));
            }
            for place in inside {
                places.remove(&place);
                let was = &mut were[place.1];
                let rest = was.components().skip(top.components().count());
                *was = from.components().chain(rest).collect();
                places.insert((key(was), place.1));
            }
        }
        let notes = were.iter().zip(paths).filter(|(was, now)| was != now);
        let notes: HashMap<_, _> = notes.map(|(was, now)| (was.clone(), now.clone())).collect();
        if notes.is_empty() {
            return None;
        }
        // No link led to a file that has only now the ending or the folder of a note.
        were.retain(|path| search::finds_note(path));
        Some(Self {
            before: Notes::new(were),
            now: Notes::new(paths.to_vec()),
            notes,
        })
    }

    /// The text with each link that led to a note and does not any more leading there again,
    /// written like it was: with the folder or the ending if it had them. With `known`, only the
    /// links that earlier moves changed, each with the name that it had before those.
    pub fn rewrite(
        &self,
        text: &str,
        mut known: Option<Vec<Renamed>>,
    ) -> Result<Option<Anew>, &'static str> {
        write_anew(text, |target, raw| {
            let (at, end) = self.before.lead(target).ok()?;
            let was = &self.before.list[at].path;
            let path = self.notes.get(was).unwrap_or(was);
            let leads = self.now.lead(target);
            if leads.is_ok_and(|(at, now)| now == end && self.now.list[at].path == *path) {
                return None;
            }
            // Its new name can be one that no link can have.
            let at = self.now.at(path)?;
            let name = target[..end].trim_end();
            let rest = &target[name.len()..];
            let now = if let Some(known) = &mut known {
                let at = known.iter().position(|known| {
                    known.now == raw(name.len()) && self.now.leads(&read(&known.was), rest, at)
                })?;
                known.remove(at).was
            } else {
                written(self.now.like(name, at, rest)?)
            };
            Some((name.len(), now))
        })
    }
}

#[cfg(test)]
mod tests;
