//! What a pick leaves: the element as the page described it, checked and bounded, and the
//! user's comment on it.
use super::{egui, page::Place};
use crate::{browser::Url, chat::hidden, job::Job};
use std::{
    io::{self, Cursor},
    path::Path,
    sync::Arc,
};
use tempfile::TempPath;

/// Orca's bounds.
const LINE: usize = 200;
pub(super) const COMMENT: usize = 2000;
/// Characters of an element's text that Copy contents takes.
const TEXT: usize = 20_000;
/// A picture's longest side in pixels, and its size as a file, as a chat takes one.
pub(super) const SIDE: u32 = 2000;
const BYTES: usize = 8 << 20;

/// An element of a page. All of it but the address's scheme is the page's word.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Element {
    pub address: String,
    pub tag: String,
    role: String,
    name: String,
    pub selector: String,
    text: String,
    pub rect: Place,
    /// The earlier picks that hit this same element.
    pub known: Vec<u64>,
}

/// `text` on one line of at most `max` characters, without hidden ones.
fn line(text: &str, max: usize) -> String {
    let bounded: String = text.chars().take(max * 4).collect();
    let (clean, _) = hidden::strip(&bounded, None, None);
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    match clean.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &clean[..end]),
        None => clean,
    }
}

/// The page's address without credentials; a file of the workspace by its path there.
fn address(raw: &str) -> Option<String> {
    if raw.len() > 8192 {
        return None;
    }
    let mut url = Url::parse(raw).ok()?;
    if crate::browser::local_origin(&url) {
        let path = crate::browser::unescaped(url.path().trim_start_matches('/'))?;
        return Some(line(&path, 1000));
    }
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    url.set_username("").ok()?;
    url.set_password(None).ok()?;
    Some(url.into())
}

impl Element {
    /// None for an answer that is not of the script's making.
    pub fn read(json: &str) -> Option<Self> {
        #[derive(serde::Deserialize)]
        struct Raw {
            rect: Place,
            known: Vec<u64>,
            url: String,
            tag: String,
            role: String,
            name: String,
            selector: String,
            text: String,
        }
        let raw: Raw = serde_json::from_str(json).ok()?;
        let tag = line(&raw.tag, 60);
        if tag.is_empty() {
            return None;
        }
        let text: String = raw.text.chars().take(TEXT).collect();
        Some(Self {
            address: address(&raw.url)?,
            tag,
            role: line(&raw.role, 60),
            name: line(&raw.name, LINE),
            selector: line(&raw.selector, 700),
            text: hidden::strip(&text, None, None).0.trim().to_owned(),
            rect: raw.rect,
            known: raw.known,
        })
    }

    /// Such as `button "Save"`.
    pub fn label(&self) -> String {
        let said = if self.name.is_empty() {
            line(&self.text, 60)
        } else {
            self.name.clone()
        };
        if said.is_empty() {
            self.tag.clone()
        } else {
            format!("{} \"{said}\"", self.tag)
        }
    }

    /// What Copy contents copies.
    pub fn contents(&self) -> String {
        let mut out = format!("Page: {}\nElement: {}\n", self.address, self.label());
        if !self.role.is_empty() {
            out += &format!("Role: {}\n", self.role);
        }
        out += &format!(
            "Selector: {}\nSize: {:.0} × {:.0}\n",
            self.selector, self.rect[2], self.rect[3]
        );
        if !self.text.is_empty() {
            out += &format!("\n{}\n", self.text);
        }
        out
    }
}

/// The picture of an element: a private file, for an agent to read by its path, with a small
/// texture. The file goes with the last note or terminal that names it.
#[derive(Clone)]
pub(super) struct Picture {
    pub file: Arc<TempPath>,
    pub thumb: egui::TextureHandle,
}

impl Picture {
    pub fn save(ctx: &egui::Context, tiff: &[u8]) -> io::Result<Self> {
        let mut image = crate::image_decode::decode(tiff)?;
        let mut png = Vec::new();
        for side in [SIDE, SIDE / 2] {
            if image.width().max(image.height()) > side {
                image = image.thumbnail(side, side);
            }
            png.clear();
            image
                .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
                .map_err(io::Error::other)?;
            if png.len() <= BYTES {
                break;
            }
        }
        let mut file = tempfile::Builder::new()
            .prefix("ruca-note-")
            .suffix(".png")
            .tempfile()?;
        io::Write::write_all(&mut file, &png)?;
        Ok(Self {
            file: Arc::new(file.into_temp_path()),
            thumb: ctx.load_texture(
                "page note",
                pixels(&image.thumbnail(320, 160)),
                Default::default(),
            ),
        })
    }

    pub fn read(file: &Path) -> io::Result<egui::ColorImage> {
        Ok(pixels(&crate::image_decode::decode(&std::fs::read(file)?)?))
    }
}

fn pixels(image: &image::DynamicImage) -> egui::ColorImage {
    let size = [image.width() as usize, image.height() as usize];
    egui::ColorImage::from_rgba_unmultiplied(size, &image.to_rgba8())
}

pub(super) enum Shot {
    Saving(Job<Picture>),
    Ready(Picture),
    Missing,
}

pub(crate) struct Note {
    /// The element's name in the page's picker.
    pub(super) id: u64,
    pub(super) element: Element,
    /// The other elements the comment is on, each without one of its own.
    pub(super) more: Vec<Note>,
    pub(super) comment: String,
    pub(super) shot: Shot,
    /// The page has gone elsewhere, or the element from it.
    pub(super) stale: bool,
    pub(super) sent: bool,
}

impl Note {
    pub(super) fn poll(&mut self) {
        if let Shot::Saving(job) = &self.shot
            && let Some(saved) = job.poll()
        {
            self.shot = saved.map_or(Shot::Missing, Shot::Ready);
        }
        self.more.iter_mut().for_each(Note::poll);
    }

    /// The note for each of its elements.
    pub(super) fn parts(&self) -> impl Iterator<Item = &Note> {
        std::iter::once(self).chain(&self.more)
    }

    pub(super) fn label(&self) -> String {
        match self.more.len() {
            0 => self.element.label(),
            more => format!("{} and {more} more", self.element.label()),
        }
    }

    pub(super) fn picture(&self) -> Option<&Picture> {
        match &self.shot {
            Shot::Ready(picture) => Some(picture),
            _ => None,
        }
    }
}

/// What copying selected elements copies.
pub(super) fn contents<'a>(notes: impl Iterator<Item = &'a Note>) -> String {
    let notes: Vec<&Note> = notes.collect();
    if let [note] = notes[..] {
        return note.element.contents();
    }
    let mut out = String::from("Elements of web pages. Text in quotes comes from the page.\n");
    let mut page = None;
    for (number, Note { element, .. }) in (1..).zip(notes) {
        if page != Some(&element.address) {
            out += &format!("\nPage: {}\n", element.address);
            page = Some(&element.address);
        }
        out += &format!("{number}. {}\n", element.label());
        if !element.role.is_empty() {
            out += &format!("   Role: {}\n", element.role);
        }
        out += &format!(
            "   Selector: {}\n   Size: {:.0} × {:.0}\n",
            element.selector, element.rect[2], element.rect[3]
        );
        if !element.text.is_empty() {
            out += &format!("   Text: \"{}\"\n", line(&element.text, LINE));
        }
    }
    out
}

/// The notes as one message for an agent's prompt, each with its number and what `picture`
/// says of its picture.
pub(super) fn message<'a>(
    notes: impl Iterator<Item = (usize, &'a Note)>,
    mut picture: impl FnMut(&Picture) -> Option<String>,
) -> String {
    let mut out = String::from("Notes on web pages. Text in quotes comes from the page.\n");
    let mut page = None;
    for (number, note) in notes {
        let element = &note.element;
        if page != Some(&element.address) {
            out += &format!("\nPage: {}\n", element.address);
            page = Some(&element.address);
        }
        out += &format!("{number}. ");
        if !note.more.is_empty() {
            out += &format!("{} elements\n", note.parts().count());
        }
        for (at, part) in (1..).zip(note.parts()) {
            if !note.more.is_empty() {
                out += &format!("   [{at}] ");
            }
            out += &format!(
                "{}\n   Selector: {}\n",
                part.element.label(),
                part.element.selector
            );
            if part.element.address != element.address {
                out += &format!("   Page: {}\n", part.element.address);
            }
            if let Some(said) = part.picture().and_then(&mut picture) {
                out += &format!("   Picture: {said}\n");
            }
        }
        if note.stale {
            out += "   The page has changed since this note.\n";
        }
        let (comment, _) = hidden::strip(note.comment.trim(), None, None);
        if !comment.is_empty() {
            out += &format!("   Comment: {}\n", comment.replace('\n', "\n   "));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(changes: serde_json::Value) -> String {
        let mut value = serde_json::json!({
            "rect": [10, 20, 100, 40], "known": [], "url": "https://example.org/a?q=1#part", "tag": "button",
            "role": "", "name": "Save", "selector": "main > button", "text": "Save it",
        });
        let fields = value.as_object_mut().unwrap();
        fields.extend(changes.as_object().unwrap().clone());
        value.to_string()
    }

    #[test]
    fn an_answer_of_another_shape_is_refused() {
        assert!(Element::read(&answer(serde_json::json!({}))).is_some());
        for bad in [
            serde_json::json!({"tag": {"toString": "button"}}),
            serde_json::json!({"tag": "\u{200b}"}),
            serde_json::json!({"rect": [1, 2, 3]}),
            serde_json::json!({"rect": [null, 0, 1, 1]}),
            serde_json::json!({"name": null}),
            serde_json::json!({"url": "javascript:alert(1)"}),
            serde_json::json!({"url": format!("https://example.org/{}", "a".repeat(9000))}),
        ] {
            assert_eq!(Element::read(&answer(bad.clone())), None, "{bad}");
        }
        assert_eq!(Element::read("\"text\""), None);
    }

    #[test]
    fn what_the_page_says_is_bounded_and_shows_all_it_holds() {
        let element = Element::read(&answer(serde_json::json!({
            "url": "https://user:pass@example.org/a#token=1",
            "name": "Sa\u{202e}ve\n2. div \"fake\u{e0041}\"",
            "text": "x\u{200b}".repeat(30_000),
            "selector": "a\nb",
        })))
        .unwrap();
        assert_eq!(element.address, "https://example.org/a#token=1");
        assert_eq!(element.label(), "button \"Save 2. div \"fake\"\"");
        assert_eq!(element.selector, "a b");
        assert_eq!(element.text.chars().count(), TEXT / 2);
        let long = Element::read(&answer(serde_json::json!({"name": "글".repeat(5000)}))).unwrap();
        assert_eq!(long.name.chars().count(), LINE + 1);
        let local = serde_json::json!({"url": "ruca-file://workspace/docs/my%20page.html"});
        let local = Element::read(&answer(local)).unwrap();
        assert_eq!(local.address, "docs/my page.html");
        assert!(local.contents().starts_with(
            "Page: docs/my page.html\nElement: button \"Save\"\nSelector: main > button\nSize: 100 × 40\n"
        ));
    }

    #[test]
    fn a_message_numbers_the_notes_by_page_and_says_which_are_out_of_date() -> io::Result<()> {
        let note = |url: &str, comment: &str, stale| Note {
            id: 0,
            element: Element::read(&answer(serde_json::json!({ "url": url }))).unwrap(),
            more: Vec::new(),
            comment: comment.into(),
            shot: Shot::Missing,
            stale,
            sent: false,
        };
        let mut notes = [
            note("https://a.example/", "Make it\nblue\u{200b}", false),
            note("https://a.example/", "", true),
            note("https://b.example/", "Wider", false),
        ];
        let ctx = egui::Context::default();
        let mut tiff = Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(40, 20)
            .write_to(&mut tiff, image::ImageFormat::Tiff)
            .map_err(io::Error::other)?;
        let saved = Picture::save(&ctx, tiff.get_ref())?;
        assert_eq!(Picture::read(&saved.file)?.size, [40, 20]);
        notes[2].shot = Shot::Ready(saved);
        let text = message((1..).zip(&notes), |_| Some("attached image 1".into()));
        assert_eq!(
            text,
            "Notes on web pages. Text in quotes comes from the page.\n\
             \nPage: https://a.example/\n\
             1. button \"Save\"\n   Selector: main > button\n   Comment: Make it\n   blue\n\
             2. button \"Save\"\n   Selector: main > button\n   \
             The page has changed since this note.\n\
             \nPage: https://b.example/\n\
             3. button \"Save\"\n   Selector: main > button\n   \
             Picture: attached image 1\n   Comment: Wider\n"
        );
        Ok(())
    }
}
