//! The targets of links that a program gives its text with OSC 8.
use alloc::{collections::BTreeMap, string::String, sync::Arc, vec::Vec};

/// How much of an OSC 8 is kept, its number and separators included. One that
/// reaches it was cut.
pub(crate) const MAX_LINK: usize = 4096;
/// The parts vte tells of one OSC. A target with more separators was cut.
const MAX_PARTS: usize = 16;

/// What the targets of one screen may take, each with `COST` for holding it.
/// This also keeps their count below what a cell can name.
const ROOM: usize = 4 * 1024 * 1024;
const COST: usize = 64;

/// Ends a link.
pub(crate) const END: &str = "\x1b]8;;\x1b\\";

/// The address in the parts of an OSC 8, empty where the link ends. One that
/// was cut, or holds what no address has, is no link: half an address leads
/// somewhere else.
pub(crate) fn target(parts: &[&[u8]]) -> String {
    let len = parts.iter().map(|part| part.len() + 1).sum::<usize>();
    if len > MAX_LINK || parts.len() == MAX_PARTS {
        return String::new();
    }
    String::from_utf8(parts[2..].join(&b';'))
        .ok()
        .filter(|uri| !uri.chars().any(char::is_control))
        .unwrap_or_default()
}

/// Targets by the number that a cell has for them.
#[derive(Clone, Debug, Default)]
pub struct Links {
    /// The number is one more than the place here.
    targets: Vec<Arc<str>>,
    numbers: BTreeMap<Arc<str>, u16>,
    used: usize,
}

impl Links {
    /// The target of a number, empty for the zero of a cell without a link.
    pub fn get(&self, number: u16) -> &str {
        usize::from(number)
            .checked_sub(1)
            .and_then(|at| self.targets.get(at))
            .map_or("", |uri| uri)
    }

    /// The number of a target, if there is room for it.
    fn number(&mut self, uri: &str, room: usize) -> Option<u16> {
        if let Some(number) = self.numbers.get(uri) {
            return Some(*number);
        }
        let used = self.used + uri.len() + COST;
        if used > room {
            return None;
        }
        let number = u16::try_from(self.targets.len() + 1).ok()?;
        let uri: Arc<str> = uri.into();
        self.targets.push(uri.clone());
        self.numbers.insert(uri, number);
        self.used = used;
        Some(number)
    }

    /// The number for new text of a target, zero for an empty one. When there
    /// is no room left, only the targets of `cells` stay, and of those the
    /// first ones up to half the room: the next time is a long way off then.
    pub fn add<'a>(
        &mut self,
        uri: &str,
        cells: impl Iterator<Item = &'a mut crate::Cell>,
    ) -> u16 {
        if uri.is_empty() {
            return 0;
        }
        if let Some(number) = self.number(uri, ROOM) {
            return number;
        }
        let old = core::mem::take(self);
        let mut moved = vec![None; old.targets.len() + 1];
        for cell in cells.filter(|cell| cell.link() != 0) {
            let number = cell.link();
            let new = moved[usize::from(number)].get_or_insert_with(|| {
                self.number(old.get(number), ROOM / 2).unwrap_or(0)
            });
            cell.set_link(*new);
        }
        self.number(uri, ROOM).unwrap_or(0)
    }
}

/// Writes the links of a screen into its formatted state.
pub struct Writer<'a> {
    pub links: &'a Links,
    /// What the targets may still take: a long one can be in every row.
    // shortcut: links past it are plain text for a view that is drawn anew.
    // Name each target once, with an ID, if a real screen gets there.
    room: usize,
}

impl<'a> Writer<'a> {
    pub fn new(links: &'a Links) -> Self {
        Self {
            links,
            room: 256 * 1024,
        }
    }

    /// Goes on with text of the link `number`, or without one.
    pub fn switch(&mut self, contents: &mut String, number: u16) {
        let uri = self.links.get(number);
        if uri.is_empty() || uri.len() > self.room {
            contents.push_str(END);
            return;
        }
        self.room -= uri.len();
        contents.push_str("\x1b]8;;");
        contents.push_str(uri);
        contents.push_str("\x1b\\");
    }
}
