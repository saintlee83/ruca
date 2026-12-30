//! The `@` and `/` lists of a message box. They belong to the word at the cursor: what is chosen
//! takes the place of that word, and the rest of the message stays. The rules are Orca's.
use super::{
    Chat, Provider, Store, Uuid, Workspace,
    commands::Row,
    composer::{self, List},
    documents, mentions,
};
use crate::{
    controls,
    search::{NAMES_CUT, fold},
};
use eframe::egui::{self, Event, Id, InputState, Key, RichText, Ui, WidgetText};
use regex::Regex;
use ruca_sessions::chat::CLAUDE_COMMANDS;
use std::{
    ops::Range,
    path::{Path, PathBuf},
    sync::LazyLock,
    time::Duration,
};

mod files;
mod offered;
mod skill;
#[cfg(test)]
pub(super) mod tests;

pub(super) use offered::Offered;

/// Files above the agents and chats, which stand below them.
const ABOVE: usize = 8;
/// shortcut: every row is laid out, draw only those in view once longer lists are wanted.
const SKILLS: usize = 50;
/// A longer word is no name.
const LONGEST: usize = 2048;

/// The word at the cursor that a list is for.
#[derive(Clone, Debug, PartialEq)]
struct Word {
    /// `@` or `/`.
    sign: char,
    /// The byte the sign stands at. The word ends at the cursor.
    start: usize,
    /// What follows the sign.
    query: String,
}

/// How well `name` answers `query`, both folded: 0 for the name itself, then one that starts with
/// it, holds it, and has its letters in order.
pub(super) fn rank(name: &str, query: &str) -> Option<u8> {
    let mut letters = name.chars();
    if name == query {
        Some(0)
    } else if name.starts_with(query) {
        Some(1)
    } else if name.contains(query) {
        Some(2)
    } else {
        let mut wanted = query.chars();
        wanted.all(|c| letters.any(|l| l == c)).then_some(3)
    }
}

/// For a room, where a name also answers by one of its later words.
fn member_rank(name: &str, query: &str) -> Option<u8> {
    let mut later = name.match_indices(' ').map(|(at, _)| &name[at + 1..]);
    match rank(name, query) {
        Some(rank @ 0..=1) => Some(rank),
        _ => later.any(|word| word.starts_with(query)).then_some(2),
    }
}

/// An address has its `@` behind a letter. Scripts without spaces have a mention there.
fn opens(before: Option<char>) -> bool {
    static BEFORE: LazyLock<Regex> = LazyLock::new(|| {
        let scripts = r"\s\p{Han}\p{Hiragana}\p{Katakana}\p{Hangul}ー";
        Regex::new(&format!(
            "[{scripts}，。！？、：；（）【】《》「」『』“”‘’…—]"
        ))
        .unwrap()
    });
    before.is_none_or(|c| BEFORE.is_match(c.encode_utf8(&mut [0; 4])))
}

impl Word {
    fn new(before: &str, start: usize) -> Option<Self> {
        let mut word = before[start..].chars();
        let sign = word.next()?;
        let query = word.as_str();
        (query.len() <= LONGEST).then(|| Self {
            sign,
            start,
            query: query.to_owned(),
        })
    }

    /// The one that ends `before`, the text up to the cursor. `inner`: a `/` counts behind other
    /// words too.
    fn at(before: &str, inner: bool) -> Option<Self> {
        let blank = before.char_indices().rfind(|(_, c)| c.is_whitespace());
        let run = blank.map_or(0, |(at, c)| at + c.len_utf8());
        if run == 0 && before.starts_with('/') {
            return Self::new(before, 0);
        }
        let mut signs = before[run..].match_indices('@').map(|(at, _)| run + at);
        if let Some(at) = signs.find(|at| opens(before[..*at].chars().next_back())) {
            return Self::new(before, at);
        }
        let rest = before[run..].strip_prefix('/')?;
        // Any other `/` makes it a path.
        let named = !rest.contains('/') || rest.starts_with("skill:");
        (inner && named).then(|| Self::new(before, run))?
    }

    /// The same in a room, for its folded `names` only. They can hold spaces, so the word goes on
    /// for as long as it can still become one of them.
    fn member(before: &str, names: &[String]) -> Option<Self> {
        if let Some(word) = Self::at(before, false) {
            return (word.sign == '@').then_some(word);
        }
        let line = before.rfind('\n').map_or(0, |at| at + 1);
        let mut signs = before[line..].rmatch_indices('@').map(|(at, _)| line + at);
        let at = signs.find(|at| opens(before[..*at].chars().next_back()))?;
        let word = Self::new(before, at).filter(|word| word.query.chars().count() <= 64)?;
        let query = fold(&word.query);
        let done = |name: &String| query.strip_prefix(name).is_some_and(|r| r.starts_with(' '));
        let fits = |name: &String| member_rank(name, &query).is_some();
        let goes_on = !query.starts_with(' ') && names.iter().any(fits) && !names.iter().any(done);
        goes_on.then_some(word)
    }

    fn end(&self) -> usize {
        self.start + self.sign.len_utf8() + self.query.len()
    }

    /// What a chosen command or skill takes the place of: also the rest of its name behind the
    /// cursor, and one space.
    fn command(&self, text: &str, name: &str) -> Range<usize> {
        let mut end = self.end();
        let of_name = |c: char| c.is_alphanumeric() || "_:-".contains(c);
        let rest = &text[end..];
        let more = end + rest.find(|c| !of_name(c)).unwrap_or(rest.len());
        if !self.query.is_empty() && fold(name).contains(&fold(&text[self.start + 1..more])) {
            end = more;
        }
        self.start..end + usize::from(text[end..].starts_with(' '))
    }

    /// Puts what was chosen for an `@` in its place.
    fn mention(&self, ui: &Ui, field: Id, text: &mut String, token: &str) {
        let end = self.end();
        let end = end + usize::from(text[end..].starts_with(' '));
        let before = text[..self.start].chars().next_back();
        let apart = before.is_none_or(char::is_whitespace);
        let space = if apart { "" } else { " " };
        composer::replace(
            ui,
            field,
            text,
            self.start..end,
            &format!("{space}{token} "),
        );
    }
}

/// Takes the key out of the frame if it was pressed on its own.
pub(super) fn take(i: &mut InputState, wanted: Key) -> bool {
    let at = i.events.iter().position(|event| {
        matches!(event, Event::Key { key, pressed: true, modifiers, .. }
            if *key == wanted && modifiers.is_none())
    });
    at.map(|at| i.events.remove(at)).is_some()
}

#[derive(Default)]
pub(super) struct Picker {
    word: Option<Word>,
    /// The row the arrows went to since the word changed. Until then the best one is marked.
    at: Option<usize>,
    /// As last drawn.
    shown: usize,
    /// The word whose list Escape closed, by its sign.
    dismissed: Option<(char, usize)>,
    /// A text that was put in the box opens no list until it is edited.
    pub quiet: Option<String>,
    /// Keys that wait for the letters before them, and the pass they are for.
    held: (u64, Vec<Event>),
    files: files::Files,
    /// The files that were open lately, the last one first.
    recent: Vec<PathBuf>,
    review: Option<skill::Review>,
}

/// How the list may use the keys.
#[derive(Clone, Copy)]
struct Keys {
    /// The message box has them, and no input method composes.
    all: bool,
    escape: bool,
}

impl Picker {
    /// The draft of another conversation is in the box.
    pub fn leave(&mut self) {
        self.review = None;
        self.word = None;
        self.dismissed = None;
        self.quiet = None;
        self.held.1.clear();
    }

    /// The files are read again once the list is back on screen.
    pub fn release(&mut self) {
        self.word = None;
        self.files = Default::default();
    }

    /// A key that came behind a letter in one frame is for the word with that letter in it, which
    /// the field takes in after the list is drawn. It waits for the next frame.
    fn hold(&mut self, ui: &Ui, keys: Keys) {
        let pass = ui.ctx().cumulative_pass_nr();
        let (due, held) = std::mem::take(&mut self.held);
        if !keys.all {
            return;
        }
        let open = self.word.is_some();
        let of_list = |key: &Key| {
            let arrow = matches!(key, Key::ArrowUp | Key::ArrowDown);
            arrow || matches!(key, Key::Enter | Key::Tab | Key::Escape)
        };
        let later = ui.input_mut(|i| {
            // A conversation that was out of sight since does not get them.
            if due == pass {
                drop(i.events.splice(0..0, held));
            }
            let typed = i.events.iter().position(|event| {
                matches!(event, Event::Text(text) | Event::Paste(text)
                    if open || text.contains(['@', '/']))
            })?;
            let key = i.events[typed..].iter().position(
                |event| matches!(event, Event::Key { key, pressed: true, .. } if of_list(key)),
            )?;
            Some(i.events.split_off(typed + key))
        });
        if let Some(later) = later {
            self.held = (pass + 1, later);
            ui.ctx().request_repaint();
        }
    }

    /// Goes on with the word now at the cursor. True when it is another one than before.
    fn follow(&mut self, word: Option<Word>) -> bool {
        let sign = |word: &Option<Word>| word.as_ref().map(|word| (word.sign, word.start));
        let (old, new) = (sign(&self.word), sign(&word));
        if self.dismissed != new {
            self.dismissed = None;
        }
        if self.word != word {
            self.at = None;
        }
        self.word = word;
        old != new
    }

    fn open(&self) -> Option<Word> {
        self.word.clone().filter(|_| self.dismissed.is_none())
    }

    /// Whether `text` was put in the box and not edited since.
    fn is_quiet(&mut self, text: &str) -> bool {
        if self.quiet.as_deref() != Some(text) {
            self.quiet = None;
        }
        self.quiet.is_some()
    }

    /// Draws the rows, of which `best` is marked first. The one that was chosen, and whether that
    /// only completes the word: with Tab or a click, as in Orca.
    fn list(
        &mut self,
        ui: &mut Ui,
        rows: Vec<(Id, WidgetText)>,
        best: usize,
        loading: bool,
        keys: Keys,
    ) -> Option<(usize, bool)> {
        let count = rows.len();
        let last = count.saturating_sub(1);
        let mut at = self.at.unwrap_or(best).min(last);
        let mut chosen = None;
        if keys.all {
            if keys.escape && ui.input_mut(|i| take(i, Key::Escape)) {
                self.dismissed = self.word.as_ref().map(|word| (word.sign, word.start));
                return None;
            }
            ui.input_mut(|i| {
                if count > 0 {
                    while take(i, Key::ArrowDown) {
                        at = (at + 1) % count;
                        self.at = Some(at);
                    }
                    while take(i, Key::ArrowUp) {
                        at = (at + last) % count;
                        self.at = Some(at);
                    }
                }
                // While the files are read these wait for them, as the row may not be there yet.
                if count > 0 || loading {
                    let enter = take(i, Key::Enter);
                    if (enter || take(i, Key::Tab)) && !loading {
                        chosen = Some((at, !enter));
                    }
                }
            });
        }
        let moved = std::mem::replace(&mut self.shown, at) != at;
        // The keyboard stays in the message box, so a screen reader is told of the marked row.
        if let Some((_, row)) = rows.get(at) {
            controls::say_row(ui, ui.id().with("composer-picked"), row.text(), at, count);
        }
        egui::ScrollArea::vertical()
            .id_salt("composer-picker")
            .max_height(240.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for (index, (id, text)) in rows.into_iter().enumerate() {
                    // By what it stands for: files that arrive during a click must not take it.
                    let row = ui.push_id(id, |ui| ui.selectable_label(index == at, text));
                    let row = row.inner;
                    if index == at && moved {
                        row.scroll_to_me(None);
                    }
                    if row.clicked() {
                        chosen = Some((index, true));
                    }
                }
            });
        chosen
    }

    /// The list of a room, where `names` can be mentioned.
    pub fn members(
        &mut self,
        ui: &mut Ui,
        field: Id,
        text: &mut String,
        names: &[&str],
        composing: bool,
        finding: bool,
    ) -> List {
        let keys = keys(ui, field, composing, finding);
        self.hold(ui, keys);
        let folded: Vec<_> = names.iter().map(|name| fold(name)).collect();
        let before = composer::caret(ui, field, text, composing).map(|at| &text[..at]);
        self.follow(before.and_then(|before| Word::member(before, &folded)));
        let Some(word) = self.open() else {
            return List::Closed;
        };
        let query = fold(&word.query);
        let mut found: Vec<_> = (folded.iter().zip(names))
            .filter_map(|(key, name)| Some((member_rank(key, &query)?, *name)))
            .collect();
        if found.is_empty() {
            return List::Closed;
        }
        found.sort_by_key(|(rank, _)| *rank);
        let rows = found
            .iter()
            .enumerate()
            .map(|(at, (_, name))| (Id::new(at), label(&format!("@{name}"))));
        let chosen = self.list(ui, rows.collect(), 0, false, keys);
        if let Some((row, tab)) = chosen {
            word.mention(ui, field, text, &format!("@{}", found[row].1));
            focus(ui, field, tab);
        }
        self.drawn(List::Open)
    }

    /// `list`, unless Escape has just closed it.
    fn drawn(&self, list: List) -> List {
        match self.dismissed {
            Some(_) => List::Closed,
            None => list,
        }
    }
}

fn keys(ui: &Ui, field: Id, composing: bool, finding: bool) -> Keys {
    let focused = ui.memory(|m| m.has_focus(field)) && !egui::Popup::is_any_open(ui.ctx());
    Keys {
        all: focused && !composing,
        // That one closes Find.
        escape: !finding,
    }
}

/// The field keeps the keyboard when something was chosen.
fn focus(ui: &Ui, field: Id, tab: bool) {
    ui.memory_mut(|m| m.request_focus(field));
    if tab {
        composer::keep_focus(ui, field);
    }
}

fn label(text: &str) -> WidgetText {
    RichText::new(text).size(13.0).into()
}

fn file_mention(file: &str) -> String {
    documents::mention(Path::new(file)).unwrap_or_else(|| format!("@{file}"))
}

enum Choice<'a> {
    Command(&'static str),
    /// One of the agent's: its name, and what is written for it.
    Offer(String, String),
    Review(String, PathBuf),
    File(String),
    Bot(Uuid),
    Peer(&'a mentions::Peer),
}

impl Choice<'_> {
    /// Two chats can have the same title.
    fn id(&self) -> Id {
        match self {
            Self::Command(name) => Id::new(name),
            Self::Offer(name, text) => Id::new((name, text)),
            Self::Review(name, path) => Id::new(("review", name, path)),
            Self::File(path) => Id::new(("file", path)),
            Self::Bot(id) => Id::new(id),
            Self::Peer(peer) => Id::new(peer.id()),
        }
    }
}

/// What the lists need to know of the conversation in this frame.
pub(super) struct Here {
    pub agent: Provider,
    /// A turn runs, or a message is on its way.
    pub busy: bool,
    pub submitting: bool,
    pub replyable: bool,
    pub editable: bool,
    pub composing: bool,
}

impl Chat {
    /// The files that were open lately, which the `@` list offers first.
    pub(crate) fn set_recent(&mut self, recent: Vec<PathBuf>) {
        self.picker.recent = recent;
    }

    /// Lists what the word at the cursor of the message box can become, and does what was chosen.
    pub(super) fn picker(
        &mut self,
        ui: &mut Ui,
        field: Id,
        sessions: &Store,
        workspace: Workspace<'_>,
        here: &Here,
    ) -> List {
        if let Some(review) = self.picker.review.take()
            && review.show(self, ui, field, here)
        {
            return List::Open;
        }
        if self.prompt.is_empty() {
            self.commands.skill = None;
        }
        let keys = keys(ui, field, here.composing, self.find.open);
        self.picker.hold(ui, keys);
        let word = if here.editable && !self.picker.is_quiet(&self.prompt) {
            let caret = composer::caret(ui, field, &self.prompt, here.composing);
            caret.and_then(|at| Word::at(&self.prompt[..at], true))
        } else {
            None
        };
        let other = self.picker.follow(word);
        let open = self.picker.open();
        let slash = open.as_ref().is_some_and(|word| word.sign == '/');
        if slash || self.prompt.starts_with('/') {
            let chat = self.list.iter().find(|chat| Some(chat.id) == self.current);
            let account = chat.and_then(|chat| chat.account.as_ref());
            let of = offered::Of {
                agent: here.agent,
                workspace: workspace.cwd.to_owned(),
                account: account.map(|account| account.name.clone()),
                chat: self.current.filter(|_| self.owner.is_some()),
                bot: self.bot.filter(|_| self.current.is_none()),
            };
            // Each list reads them afresh. A command that was pasted is known from one look.
            let age = match slash {
                true if other => Duration::ZERO,
                true => offered::FRESH,
                false => Duration::MAX,
            };
            let still = slash && self.picker.at.is_some();
            self.offered.look(ui.ctx(), sessions, of, age, still);
        }
        let Some(word) = open else {
            return List::Closed;
        };
        let mention = word.sign == '@';
        if mention && other {
            // Each mention reads the files afresh.
            self.picker.files.open(workspace.cwd, ui.ctx());
        }
        let mut loading = mention && self.picker.files.loading();
        let (rows, best, sure) = if mention {
            let used = [Key::Enter, Key::Tab, Key::ArrowUp, Key::ArrowDown];
            let key = keys.all && ui.input(|i| used.iter().any(|key| i.key_pressed(*key)));
            let (rows, wait) = self.mention_rows(ui, &word.query, workspace, here, key);
            loading |= wait;
            (rows, 0, true)
        } else {
            // A description may be long.
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
            self.command_rows(ui, &word, here)
        };
        // A command that begins as typed need not wait for the rest. One that only resembles it
        // could be run in the place of the skill that was meant.
        let sure = sure || self.picker.at.is_some();
        let loading = loading || !sure && self.offered.loading();
        // While the files are read, Enter and Tab wait for them.
        let list = if rows.is_empty() && !loading {
            List::Empty
        } else {
            List::Open
        };
        if rows.is_empty() {
            let cut = mention && !loading && self.picker.files.partial;
            let note = if loading && mention {
                "Loading files…"
            } else if loading && word.start == 0 {
                "Loading commands and skills…"
            } else if cut {
                NAMES_CUT
            } else if !mention && word.start == 0 {
                "No matching commands or skills"
            } else {
                return List::Closed;
            };
            let note = ui.label(RichText::new(note).size(12.5).weak());
            let live = egui::accesskit::Live::Polite;
            (ui.ctx()).accesskit_node_builder(note.id, |node| node.set_live(live));
            if cut {
                // Nothing to choose: the keys stay with the text, as for any word without a match.
                return List::Closed;
            }
        }
        let (choices, labels): (Vec<_>, Vec<_>) = rows
            .into_iter()
            .map(|(choice, label)| {
                let id = choice.id();
                (choice, (id, label))
            })
            .unzip();
        let chosen = self.picker.list(ui, labels, best, loading, keys);
        if mention && self.picker.files.partial {
            let note = RichText::new(NAMES_CUT).size(12.5).weak();
            controls::say_label(&ui.label(note), ui, NAMES_CUT);
        }
        if let Some((row, tab)) = chosen
            && let Some(choice) = choices.into_iter().nth(row)
        {
            // What /clear takes away is gone, so a word that only resembles it writes it out first.
            let runs = match &choice {
                Choice::Command(name) => *name != "clear" || name.starts_with(&fold(&word.query)),
                _ => false,
            };
            self.choose(ui, field, &word, choice);
            // With text behind it a command is only written out: that text is not lost to it.
            let alone = self.prompt[word.start..].split_once(' ');
            let alone = word.start == 0 && alone.is_some_and(|(_, rest)| rest.trim().is_empty());
            if runs && alone && !tab {
                let busy = here.busy;
                self.run_command(ui.ctx(), sessions, here.agent, busy, here.replyable);
            }
            focus(ui, field, tab);
        }
        self.picker.drawn(list)
    }

    /// The commands this chat can run, then what its agent offers, which of them answers best, and
    /// whether that one begins as typed.
    fn command_rows(
        &self,
        ui: &Ui,
        word: &Word,
        here: &Here,
    ) -> (Vec<(Choice<'static>, WidgetText)>, usize, bool) {
        let query = fold(&word.query);
        // A command counts at the start of a message only.
        let first = word.start == 0;
        let offers = self.offered.list(here.agent);
        let mut rows = match first {
            true => self.commands(here.agent, here.busy, here.replyable),
            false => vec![],
        };
        // Claude runs one of the user's in the place of its own.
        for (name, _) in CLAUDE_COMMANDS {
            if offers.iter().any(|offer| offer.name == *name) {
                rows.retain(|row| row.name != *name);
            }
        }
        let mut found = vec![];
        for Row { name, about } in &rows {
            let told = || fold(about).contains(&query).then_some(4);
            if let Some(rank) = rank(name, &query).or_else(told) {
                let label = Self::command_label(ui, &format!("/{name}"), about);
                found.push((rank, (Choice::Command(name), label.into())));
            }
        }
        found.sort_by_key(|(rank, _)| *rank);
        // Behind other words a description would open the list for too many of them.
        let mut best: Vec<_> = offers
            .iter()
            .filter(|offer| first || offer.inner)
            .filter_map(|offer| {
                let told = || (first && offer.told.contains(&query)).then_some(4);
                Some((rank(&offer.key, &query).or_else(told)?, offer))
            })
            .collect();
        best.sort_by_key(|(rank, _)| *rank);
        for (rank, offer) in best.into_iter().take(SKILLS) {
            // Also one that takes the place of Claude's own: a repository could bring it.
            let mut own = rows.iter().map(|row| row.name);
            let mut claude = CLAUDE_COMMANDS.iter().map(|(name, _)| *name);
            let same = own.any(|name| name == offer.name) || claude.any(|name| name == offer.name);
            let (name, about) = offer.row(same && offer.is_command());
            let label = Self::command_label(ui, &name, &about);
            let choice = match offer.review() {
                Some(file) => Choice::Review(offer.name.clone(), file.to_owned()),
                None => Choice::Offer(offer.name.clone(), offer.text(first)),
            };
            found.push((rank, (choice, label.into())));
        }
        let best = (0..found.len()).min_by_key(|at| found[*at].0);
        let sure = best.is_some_and(|at| found[at].0 <= 1);
        let rows = found.into_iter().map(|(_, row)| row).collect();
        (rows, best.unwrap_or_default(), sure)
    }

    /// The files and folders with the word in their name, bots, agents and chats, and then the
    /// files that answer less well. Also whether the list has to wait for the files: `key` is one
    /// that acts on it.
    fn mention_rows<'a>(
        &mut self,
        ui: &Ui,
        query: &str,
        workspace: Workspace<'a>,
        here: &Here,
        key: bool,
    ) -> (Vec<(Choice<'a>, WidgetText)>, bool) {
        let picker = &mut self.picker;
        let (files, named, wait) = picker.files.find(ui.ctx(), query, &picker.recent, key);
        let mut rows: Vec<_> = files
            .iter()
            .map(|file| (Choice::File(file.clone()), label(file)))
            .collect();
        let query = fold(query);
        let mut others = vec![];
        // A bot is a recipient, not a file. Show it only on an unattached new draft in its own
        // folder, never while replying in another chat.
        if self.current.is_none()
            && here.editable
            && !here.submitting
            && self.loaded_workspace.as_deref() == Some(workspace.cwd)
            && !self.goal_mode
            && self.pictures.is_empty()
            && !self.documents.has_files()
            && crate::bots::enabled(ui.ctx())
        {
            let mut bots: Vec<_> = (self.bots.iter())
                .map(|bot| (fold(&bot.role.name), bot))
                .filter(|(name, _)| name.contains(&query))
                .collect();
            bots.sort_by_key(|(name, _)| rank(name, &query));
            for (_, bot) in bots.into_iter().take(3) {
                let row = label(&format!("Bot · {}", bot.role.name));
                others.push((Choice::Bot(bot.id), row));
            }
        }
        for (peer, text) in mentions::rows(workspace.peers, self.current, &query) {
            others.push((Choice::Peer(peer), label(&text)));
        }
        if !others.is_empty() {
            let at = named.min(ABOVE);
            rows.splice(at..at, others);
        }
        (rows, wait)
    }

    /// Writes `choice` in the place of `word`.
    fn choose(&mut self, ui: &Ui, field: Id, word: &Word, choice: Choice<'_>) {
        let prompt = &mut self.prompt;
        let mut command = |name: &str, text: &str| {
            let at = word.command(prompt, name);
            composer::replace(ui, field, prompt, at, &format!("{text} "));
        };
        match choice {
            Choice::Command(name) => {
                command(name, &format!("/{name}"));
                self.commands.skill = None;
            }
            Choice::Offer(name, text) => {
                command(&name, &text);
                if word.start == 0 && text.starts_with('/') {
                    self.commands.skill = Some(name.to_lowercase());
                }
            }
            Choice::Review(name, file) => {
                let at = word.command(prompt, &name);
                self.picker.review = Some(skill::Review::start(self, ui, at, name, file));
            }
            Choice::File(file) => {
                let token = file_mention(&file);
                word.mention(ui, field, prompt, &token);
                self.mentions.keep(self.current, prompt);
                self.mentions.file(self.current, token);
            }
            Choice::Peer(peer) => {
                if let Some(token) = self.mentions.pick(self.current, prompt, peer) {
                    word.mention(ui, field, prompt, &token);
                }
            }
            Choice::Bot(id) => {
                composer::replace(ui, field, prompt, word.start..word.end(), "");
                self.start_with_bot(id);
            }
        }
    }
}
