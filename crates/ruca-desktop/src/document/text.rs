use eframe::egui::TextBuffer;
use std::ops::{Deref, DerefMut, Range};
use std::sync::atomic::{AtomicU64, Ordering};

/// The text of a document, with a stamp that stays only as long as nothing can have changed it:
/// two with the same stamp are the same text. Every way to change the text goes through
/// [`DerefMut`], which gives it a new one, so nobody has to remember to.
#[derive(Clone)]
pub struct Text {
    text: String,
    stamp: u64,
}

impl Text {
    pub(crate) fn stamp(&self) -> u64 {
        self.stamp
    }
}

fn stamp() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    LAST.fetch_add(1, Ordering::Relaxed)
}

impl From<String> for Text {
    fn from(text: String) -> Self {
        let stamp = stamp();
        Self { text, stamp }
    }
}

impl From<&str> for Text {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

impl From<Text> for String {
    fn from(text: Text) -> Self {
        text.text
    }
}

impl Deref for Text {
    type Target = String;

    fn deref(&self) -> &String {
        &self.text
    }
}

impl DerefMut for Text {
    fn deref_mut(&mut self) -> &mut String {
        self.stamp = stamp();
        &mut self.text
    }
}

impl AsRef<str> for Text {
    fn as_ref(&self) -> &str {
        &self.text
    }
}

impl<T: AsRef<str> + ?Sized> PartialEq<T> for Text {
    fn eq(&self, other: &T) -> bool {
        self.text == other.as_ref()
    }
}

impl std::fmt::Debug for Text {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.text.fmt(f)
    }
}

/// egui's field asks for `&mut` in every frame, and changes the text in few of them.
impl TextBuffer for Text {
    fn is_mutable(&self) -> bool {
        true
    }

    fn as_str(&self) -> &str {
        &self.text
    }

    fn insert_text(&mut self, text: &str, char_index: usize) -> usize {
        (**self).insert_text(text, char_index)
    }

    fn delete_char_range(&mut self, char_range: Range<usize>) {
        (**self).delete_char_range(char_range);
    }

    fn type_id(&self) -> std::any::TypeId {
        std::any::TypeId::of::<Self>()
    }
}
