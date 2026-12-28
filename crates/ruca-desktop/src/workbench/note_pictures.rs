//! Pictures pasted or dropped into a Markdown file that is being edited. Each is saved beside
//! the note, and only then a link to it is put where the caret was.
use super::{Desktop, Path, PathBuf, egui, is_picture, typing};
use crate::{
    chat,
    document::Document,
    explorer::{Explorer, PICTURE_BYTES, copy::Destination},
    job::Job,
    sidebar::END_LIMIT,
    terminal::image_paste::Reader,
    toast,
};
use egui::{Context, Id};
use ruca_sessions::Uuid;
use std::{
    collections::VecDeque,
    fs::File,
    io::{self, Read},
    ops::Range,
    time::{Instant, UNIX_EPOCH},
};
use unicode_normalization::UnicodeNormalization;

pub(super) enum Picture {
    Pasted(Reader),
    /// One inside the workspace is linked where it is.
    File(PathBuf),
}

/// What became of the pictures of one paste or drop.
struct Saved {
    links: Vec<String>,
    /// The files that are new, by their path in the workspace.
    files: Vec<PathBuf>,
    errors: Vec<String>,
}

struct Saving {
    workspace: PathBuf,
    note: PathBuf,
    field: Id,
    /// The text as it was last seen, and what the links take the place of there.
    text: String,
    place: Option<Range<usize>>,
    job: Job<Saved>,
}

/// The pictures being saved, in the order they were given.
#[derive(Default)]
pub(crate) struct NotePictures {
    saving: VecDeque<Saving>,
    /// The first one, saved but waiting for its note.
    saved: Option<Saved>,
}

/// Whether a dropped file is a picture for a note.
pub(super) fn accepts(path: &Path) -> bool {
    is_picture(path) || heic(path)
}

/// What an iPhone takes. No browser shows it, so it is converted as for a chat.
fn heic(path: &Path) -> bool {
    let kind = path.extension().unwrap_or_default();
    cfg!(target_os = "macos")
        && (kind.eq_ignore_ascii_case("heic") || kind.eq_ignore_ascii_case("heif"))
}

fn read(path: &Path) -> io::Result<(String, Vec<u8>)> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if !path.symlink_metadata()?.is_file() {
        return Err(io::Error::other("Only a regular file can be copied in."));
    }
    #[cfg(target_os = "macos")]
    if heic(path) {
        return chat::picked_picture(path);
    }
    let mut bytes = vec![];
    let limit = PICTURE_BYTES as u64;
    File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() > PICTURE_BYTES {
        return Err(io::Error::other(
            "It is larger than 16 MiB, so no preview could show it.",
        ));
    }
    Ok((name.into_owned(), bytes))
}

/// The parts of a path as Git has them. On macOS the names on the disk can be decomposed, which
/// Git undoes, and a link written like them would lead nowhere on GitHub or another system.
fn parts(path: &Path) -> Vec<String> {
    let parts = path.components().map(|part| part.as_os_str());
    let parts = parts.map(|part| match part.to_string_lossy() {
        part if cfg!(target_os = "macos") => part.nfc().collect(),
        part => part.into_owned(),
    });
    parts.collect()
}

/// The way from the folder of a note to a file, both by their path in the workspace, as an
/// address in Markdown.
fn link(folder: &Path, file: &Path) -> String {
    let (from, to) = (parts(folder), parts(file));
    let same = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut parts = vec!["..".to_owned(); from.len() - same];
    for part in &to[same..] {
        let mut written = String::new();
        for byte in part.bytes() {
            // As Orca does, and parentheses too, which can end the address.
            if byte.is_ascii_alphanumeric() || b"-_.!~*'".contains(&byte) {
                written.push(byte.into());
            } else {
                written.push_str(&format!("%{byte:02X}"));
            }
        }
        parts.push(written);
    }
    format!("![]({})", parts.join("/"))
}

/// Saves one picture into `to`, the folder of the note, and tells its path in the workspace.
/// One that is in the workspace already is only found, so there is nothing new.
fn save(
    picture: Picture,
    workspace: &Path,
    folder: &Path,
    to: &Destination,
) -> io::Result<(PathBuf, bool)> {
    let (name, bytes) = match picture {
        Picture::Pasted(read) => {
            let (name, bytes) = chat::pasted_picture(read()?)?;
            let kind = Path::new(&name).extension().unwrap_or_default();
            let time = UNIX_EPOCH.elapsed().unwrap_or_default().as_millis();
            let name = format!("ruca-paste-{time}-{}", Uuid::new_v4());
            (format!("{name}.{}", kind.to_string_lossy()), bytes)
        }
        Picture::File(path) => {
            let (root, real) = (workspace.canonicalize()?, path.canonicalize()?);
            if let Ok(inside) = real.strip_prefix(root)
                && real.is_file()
                && !heic(&path)
            {
                return Ok((inside.to_owned(), false));
            }
            read(&path)?
        }
    };
    // As typed on a keyboard: Git changes the name on macOS, but not the link.
    let name: String = name.nfc().collect();
    Ok((folder.join(to.save(&name, &bytes)?), true))
}

/// Keeps `place` at the same characters of a text of which some were changed. What is written at
/// the place itself comes behind it. None if the text around it is gone.
fn follow(place: Range<usize>, old: &str, new: &str) -> Option<Range<usize>> {
    let same = |(a, b): &(u8, u8)| a == b;
    let start = old.bytes().zip(new.bytes()).take_while(same).count();
    let start = old.floor_char_boundary(start);
    let ends = old[start..].bytes().rev().zip(new[start..].bytes().rev());
    let end = old.ceil_char_boundary(old.len() - ends.take_while(same).count());
    if end <= place.start && start < place.start {
        let shift = |at: usize| at + new.len() - old.len();
        Some(shift(place.start)..shift(place.end))
    } else if start >= place.end {
        Some(place)
    } else if start >= place.start && end <= place.end {
        // The selection it would have taken the place of was typed over.
        Some(start..start)
    } else {
        None
    }
}

impl Saving {
    /// The note if it is still open and can be edited.
    fn document<'a>(
        &self,
        workspace: Option<&Path>,
        explorer: &'a mut Option<Explorer>,
    ) -> Option<&'a mut Document> {
        let explorer = explorer.as_mut()?;
        let mut docs = explorer.documents.iter_mut();
        let open = docs.find(|doc| doc.path == self.note && !doc.read_only);
        open.filter(|_| workspace == Some(&self.workspace))
    }
}

impl NotePictures {
    pub fn saving(&self) -> bool {
        !self.saving.is_empty()
    }

    pub(super) fn saving_into(&self, note: &Path) -> bool {
        self.saving.iter().any(|saving| saving.note == note)
    }

    /// Ruca can be made to quit without another frame. No picture is left half written then.
    pub fn finish(&mut self) {
        let until = Instant::now() + END_LIMIT;
        for saving in self.saving.drain(..) {
            let _ = saving
                .job
                .settle(until.saturating_duration_since(Instant::now()));
        }
    }
}

impl Desktop {
    /// Saves pictures for the note edited in `field`. Their links take the place of what is
    /// selected there if that is `replaced`, and else come where the caret is.
    pub(super) fn give_pictures(
        &mut self,
        ctx: &Context,
        note: &Path,
        field: Id,
        pictures: Vec<Picture>,
        replaced: bool,
    ) {
        let (Some(workspace), Some(explorer)) = (&self.workspace, &self.explorer) else {
            return;
        };
        if self.archived.iter().any(|w| w.path == *workspace) {
            self.error = Some("Restore this archived worktree to add pictures.".into());
            return;
        }
        let Some(doc) = explorer.documents.iter().find(|doc| doc.path == note) else {
            return;
        };
        let folder = note.parent().unwrap_or(Path::new("")).to_owned();
        let to = match Destination::new(explorer, &folder) {
            Ok(to) => to,
            Err(e) => {
                self.error = Some(format!("The picture was not saved. {e}"));
                return;
            }
        };
        let (selected, caret) = typing::selected(ctx, field, &doc.text);
        let root = workspace.clone();
        self.note_pictures.saving.push_back(Saving {
            workspace: workspace.clone(),
            note: note.to_owned(),
            field,
            text: doc.text.to_string(),
            place: Some(if replaced { selected } else { caret..caret }),
            job: Job::start(ctx, move || {
                let (mut links, mut files, mut errors) = (vec![], vec![], vec![]);
                for picture in pictures {
                    let name = match &picture {
                        Picture::File(path) => {
                            let name = path.file_name().unwrap_or_default();
                            format!("{}: ", name.to_string_lossy())
                        }
                        Picture::Pasted(_) => String::new(),
                    };
                    match save(picture, &root, &folder, &to) {
                        Ok((file, new)) => {
                            links.push(link(&folder, &file));
                            files.extend(new.then_some(file));
                        }
                        Err(e) => errors.push(format!("{name}{e}")),
                    }
                }
                Ok(Saved {
                    links,
                    files,
                    errors,
                })
            }),
        });
        ctx.request_repaint();
    }

    /// Puts the links to pictures that were saved into their notes.
    pub(crate) fn poll_note_pictures(&mut self, ctx: &Context) {
        while !self.note_pictures.saving.is_empty() {
            let here = self.workspace.clone();
            for saving in &mut self.note_pictures.saving {
                if let Some(doc) = saving.document(here.as_deref(), &mut self.explorer)
                    && doc.text != saving.text
                {
                    let place = saving.place.take();
                    saving.place = place.and_then(|place| follow(place, &saving.text, &doc.text));
                    saving.text.clone_from(&doc.text);
                }
            }
            let first = &self.note_pictures.saving[0];
            if self.note_pictures.saved.is_none() {
                let Some(saved) = first.job.poll() else {
                    return;
                };
                self.note_pictures.saved = Some(saved.unwrap_or_else(|e| Saved {
                    links: vec![],
                    files: vec![],
                    errors: vec![e.to_string()],
                }));
            }
            // A syllable being composed would be torn, and a comparison shows the text as it is.
            // Closing Ruca waits for this, so it does not wait for either.
            let busy = typing::composing(ctx, first.field) || self.disk_change.comparing();
            if busy && self.next.is_none() {
                return;
            }
            let saved = self.note_pictures.saved.take().expect("polled above");
            let first = self.note_pictures.saving.pop_front().expect("one at least");
            if !saved.errors.is_empty() {
                let errors = saved.errors.join(" ");
                self.error = Some(format!("A picture was not saved. {errors}"));
            }
            if !saved.links.is_empty() {
                let doc = first.document(here.as_deref(), &mut self.explorer);
                if let Some((doc, place)) = doc.zip(first.place.clone()) {
                    // On one line: another one would end the table or heading it is in.
                    let links = saved.links.join(" ");
                    typing::insert(ctx, first.field, &mut doc.text, place.clone(), &links);
                    // What was given later comes behind it, also at the same place.
                    for later in &mut self.note_pictures.saving {
                        if (&later.workspace, &later.note) == (&first.workspace, &first.note) {
                            let moved = |at| typing::moved(at, &place, links.len());
                            let at = later.place.take();
                            later.place = at.map(|at| moved(at.start)..moved(at.end));
                            later.text.clone_from(&doc.text);
                        }
                    }
                    self.edited_at = Some(Instant::now());
                } else {
                    let names = |files: &[PathBuf]| {
                        let names = files.iter().map(|file| file.display().to_string());
                        names.collect::<Vec<_>>().join(", ")
                    };
                    let kept = if saved.files.is_empty() {
                        String::new()
                    } else {
                        format!(" This file was saved and is kept: {}", names(&saved.files))
                    };
                    let note = first.note.display();
                    toast::warning(
                        ctx,
                        format!(
                            "The place for a picture in {note} is gone, so no link was put in.{kept}"
                        ),
                    );
                }
            }
            if !saved.files.is_empty() && here.as_ref() == Some(&first.workspace) {
                self.review.invalidate();
                self.invalidate_explorer_search();
                if let Some(explorer) = &mut self.explorer {
                    explorer.refresh();
                }
            }
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests;
