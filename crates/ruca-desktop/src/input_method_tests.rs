//! Typing with an input method on macOS, from what AppKit asks of winit's view up to the text of
//! a field. `Mac` stands in for the view of winit 0.30.13, as a real one needs a window and a
//! keyboard. What it sends goes through the adapter of `vendor/egui-winit`.
use eframe::egui::{
    self, Context, Event, Id, ImeEvent, Key, Modifiers, PointerButton, Pos2, TextEdit, ViewportId,
    os::OperatingSystem,
    text::{CCursor, CCursorRange},
};
use egui_kittest::Harness;
use egui_winit::{
    keys::{Syllable, menu},
    winit::{
        event::Ime,
        raw_window_handle::{DisplayHandle, HandleError, HasDisplayHandle},
    },
};
use std::time::{Duration, Instant};

/// What the input method has AppKit ask of the view.
#[derive(Clone)]
pub(crate) enum Ask {
    /// `setMarkedText`: this is composed so far.
    Mark(String),
    /// `insertText`
    Insert(String),
    /// `doCommandBySelector`, for a key that types nothing.
    Command,
}
use Ask::{Command, Insert, Mark};

/// A key, what is asked while AppKit handles it, and what the keyboard has on it.
#[derive(Clone)]
pub(crate) struct Stroke(pub Vec<Ask>, pub Key, pub &'static str);

/// winit's `ImeState`.
#[derive(Clone, Copy, PartialEq)]
enum State {
    Disabled,
    Ground,
    Preedit,
    Committed,
}

struct NoDisplay;

impl HasDisplayHandle for NoDisplay {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Err(HandleError::NotSupported)
    }
}

pub(crate) struct Mac {
    pub adapter: egui_winit::State,
    state: State,
    /// `hasMarkedText`
    marked: bool,
    sent: Vec<Ime>,
}

impl Mac {
    pub fn new(ctx: &Context) -> Self {
        ctx.set_os(OperatingSystem::Mac);
        Self {
            adapter: egui_winit::State::new(
                ctx.clone(),
                ViewportId::ROOT,
                &NoDisplay,
                None,
                None,
                None,
            ),
            state: State::Disabled,
            marked: false,
            sent: vec![],
        }
    }

    fn send(&mut self, ime: Ime) {
        self.adapter.on_ime(&ime);
        self.sent.push(ime);
    }

    /// Returns whether the key is meant for the window.
    pub fn ask(&mut self, asks: &[Ask]) -> bool {
        let mut forward = false;
        for ask in asks {
            match ask {
                Mark(text) => {
                    self.marked = !text.is_empty();
                    if self.state == State::Disabled {
                        self.send(Ime::Enabled);
                    }
                    self.state = if self.marked {
                        State::Preedit
                    } else {
                        State::Ground
                    };
                    let cursor = self.marked.then_some((text.len(), text.len()));
                    self.send(Ime::Preedit(text.clone(), cursor));
                }
                Insert(text)
                    if self.marked
                        && self.state != State::Disabled
                        && !text.starts_with(char::is_control) =>
                {
                    self.send(Ime::Preedit(String::new(), None));
                    self.send(Ime::Commit(text.clone()));
                    self.state = State::Committed;
                }
                Insert(_) => {}
                Command if self.state == State::Committed => {}
                Command => {
                    forward = true;
                    if self.marked && self.state == State::Preedit {
                        self.state = State::Ground;
                    }
                }
            }
        }
        forward
    }

    /// `keyDown`, and then `keyUp`.
    pub fn key(&mut self, Stroke(asks, key, text): &Stroke) {
        let before = self.state;
        let mut forward = self.ask(asks);
        match self.state {
            State::Committed => {
                self.marked = false;
                self.state = State::Ground;
            }
            State::Preedit => {}
            state => forward |= before == state,
        }
        let up = self.state != State::Preedit;
        let events = &mut self.adapter.egui_input_mut().events;
        let press = |pressed| Event::Key {
            key: *key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        if forward {
            events.push(press(true));
            if !text.is_empty() {
                events.push(Event::Text((*text).into()));
            }
        }
        if up {
            events.push(press(false));
        }
    }

    /// The first key after another input source was chosen.
    fn switched(&mut self) {
        if self.state != State::Disabled {
            self.state = State::Disabled;
            self.send(Ime::Disabled);
        }
    }

    /// `unmarkText`, with which the adapter has the input method forget what it composed.
    fn unmark(&mut self) {
        self.marked = false;
        self.send(Ime::Preedit(String::new(), None));
        if self.state != State::Disabled {
            self.state = State::Ground;
        }
    }

    /// A frame, and what the adapter does when it is drawn.
    pub fn draw<S>(&mut self, h: &mut Harness<'_, S>) {
        let events = std::mem::take(&mut self.adapter.egui_input_mut().events);
        h.input_mut().events.extend(events);
        h.step();
        if self.adapter.leave_composition(false) {
            self.unmark();
        }
    }

    /// Draws a frame after so many keys.
    pub fn types<S>(&mut self, h: &mut Harness<'_, S>, keys: &[Stroke], at_once: usize) {
        for keys in keys.chunks(at_once) {
            for key in keys {
                self.key(key);
            }
            self.draw(h);
        }
        h.run_steps(3);
    }

    /// Tells whether the input method goes on with what it composed.
    pub fn click<S>(&mut self, h: &mut Harness<'_, S>, pos: Pos2) -> bool {
        h.input_mut().events.push(Event::PointerMoved(pos));
        h.step();
        let left = self.adapter.leave_composition(true);
        if left {
            self.unmark();
        }
        for pressed in [true, false] {
            let press = Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            self.adapter.egui_input_mut().events.push(press);
            self.draw(h);
        }
        h.run_steps(2);
        !left
    }
}

/// What a syllable goes through until it is complete, a key each.
fn stages(syllable: char) -> Vec<String> {
    const FIRST: &str = "ㄱㄲㄴㄷㄸㄹㅁㅂㅃㅅㅆㅇㅈㅉㅊㅋㅌㅍㅎ";
    match syllable {
        'ㄱ'..='ㅎ' => vec![syllable.into()],
        '가'..='힣' => {
            let at = syllable as u32 - '가' as u32;
            let first = FIRST.chars().nth((at / 588) as usize).unwrap();
            let open = char::from_u32(syllable as u32 - at % 28).unwrap();
            let mut stages = vec![first, open, syllable];
            stages.dedup();
            stages.into_iter().map(String::from).collect()
        }
        _ => vec![],
    }
}

/// The keys for `text` with the Korean 2-Set input method. `⌫` is Backspace.
pub(crate) fn korean(text: &'static str) -> Vec<Stroke> {
    let mut open: Vec<String> = vec![];
    let mut keys = vec![];
    for (at, c) in text.char_indices() {
        let composed = stages(c);
        if !composed.is_empty() {
            let done = open.pop();
            open.clear();
            for stage in composed {
                let ended = done.clone().filter(|_| open.is_empty()).map(Insert);
                open.push(stage.clone());
                let asks = ended.into_iter().chain([Mark(stage)]).collect();
                keys.push(Stroke(asks, Key::A, "a"));
            }
            continue;
        }
        if c == '⌫' && open.pop().is_some() {
            let left = open.last().cloned().unwrap_or_default();
            keys.push(Stroke(vec![Mark(left)], Key::Backspace, ""));
            continue;
        }
        let ended = open.drain(..).next_back().map(Insert);
        let (ask, key, typed) = match c {
            '\n' => (Command, Key::Enter, ""),
            '⌫' => (Command, Key::Backspace, ""),
            c => (Insert(c.into()), Key::A, &text[at..at + c.len_utf8()]),
        };
        keys.push(Stroke(ended.into_iter().chain([ask]).collect(), key, typed));
    }
    keys
}

fn first() -> Id {
    Id::new("first")
}

fn second() -> Id {
    Id::new("second")
}

/// Two fields, the first of which has the keyboard, and room to click beside them.
fn fields(texts: [&str; 2]) -> (Harness<'static, [String; 2]>, Mac) {
    let mut h = Harness::builder()
        .with_size(egui::vec2(400., 300.))
        .build_ui_state(
            |ui, [one, two]: &mut [String; 2]| {
                ui.add(TextEdit::multiline(one).id(first()).desired_width(200.));
                ui.add(TextEdit::singleline(two).id(second()).desired_width(200.));
            },
            texts.map(str::to_owned),
        );
    h.ctx.memory_mut(|m| m.request_focus(first()));
    h.run_steps(2);
    let mac = Mac::new(&h.ctx);
    (h, mac)
}

fn mark(text: &str) -> Ask {
    Mark(text.into())
}

fn insert(text: &str) -> Ask {
    Insert(text.into())
}

fn select(ctx: &Context, field: Id, range: [usize; 2]) {
    let mut state = TextEdit::load_state(ctx, field).unwrap();
    let range = CCursorRange::two(CCursor::new(range[0]), CCursor::new(range[1]));
    state.cursor.set_char_range(Some(range));
    state.store(ctx, field);
}

fn selected(ctx: &Context, field: Id) -> std::ops::Range<usize> {
    let state = TextEdit::load_state(ctx, field).unwrap();
    state.cursor.char_range().unwrap().as_sorted_char_range()
}

#[test]
fn korean_comes_out_as_it_was_typed() {
    for (typed, text) in [
        ("한글)", "한글)"),
        ("한글 ", "한글 "),
        ("한글.", "한글."),
        ("(가)나,다!라.", "(가)나,다!라."),
        ("값은 ㅋ ㅋ.", "값은 ㅋ ㅋ."),
        // Backspace takes a letter at a time, and the last one with nothing left behind.
        ("한⌫", "하"),
        ("한⌫⌫⌫", ""),
        ("한ㅎ⌫", "한"),
        ("한ㅎ⌫글 ㅎ⌫", "한글 "),
    ] {
        // Several keys can come in one frame.
        for at_once in 1..=5 {
            let (mut h, mut mac) = fields(["앞뒤", ""]);
            select(&h.ctx, first(), [1, 1]);
            mac.types(&mut h, &korean(typed), at_once);
            assert_eq!(h.state()[0], format!("앞{text}뒤"), "{typed:?} {at_once}");
            let at = 1 + text.chars().count();
            let marked = usize::from(typed == "한⌫");
            assert_eq!(selected(&h.ctx, first()), at - marked..at, "{typed:?}");
        }
    }
    let (mut h, mut mac) = fields(["", ""]);
    mac.types(&mut h, &korean("(가) 나, 다!⌫? ab 라\n\n"), 1);
    assert_eq!(h.state()[0], "(가) 나, 다? ab 라\n");
    // What was selected is replaced.
    for typed in ["한 ", "ㅎ⌫한 "] {
        let (mut h, mut mac) = fields(["one two", ""]);
        select(&h.ctx, first(), [0, 3]);
        mac.types(&mut h, &korean(typed), 1);
        assert_eq!(h.state()[0], "한  two");
    }
}

/// winit keeps the key that ends a syllable to itself if it types nothing.
#[test]
fn an_enter_that_ends_a_syllable_comes_with_the_next_press() {
    let (mut h, mut mac) = fields(["", ""]);
    mac.types(&mut h, &korean("한\n"), 1);
    assert_eq!(h.state()[0], "한");
    mac.types(&mut h, &korean("\n글.\n"), 1);
    assert_eq!(h.state()[0], "한\n글.\n");
}

#[test]
fn other_input_methods_and_dead_keys_write_what_they_commit() {
    let key = |asks: &[Ask], key, text| Stroke(asks.to_vec(), key, text);
    // The last consonant of a syllable goes over to the next one.
    let moved = [
        key(&[mark("가")], Key::K, "k"),
        key(&[mark("갑")], Key::Q, "q"),
        key(&[insert("가"), mark("비")], Key::L, "l"),
        key(&[insert("비"), insert(".")], Key::Period, "."),
    ];
    let japanese = [
        key(&[mark("ｎ")], Key::N, "n"),
        key(&[mark("に")], Key::I, "i"),
        key(&[mark("にほん")], Key::N, "n"),
        key(&[mark("日本")], Key::Space, " "),
        // Enter only confirms.
        key(&[insert("日本")], Key::Enter, ""),
        key(&[mark("。")], Key::Period, "."),
        key(&[insert("。"), mark("ご")], Key::G, "g"),
        key(&[insert("ご")], Key::Enter, ""),
    ];
    let chinese = [
        key(&[mark("n")], Key::N, "n"),
        key(&[mark("ni")], Key::I, "i"),
        // The first candidate, and a comma behind the next one.
        key(&[insert("你")], Key::Num1, "1"),
        key(&[mark("hao")], Key::O, "o"),
        key(&[insert("好"), insert("，")], Key::Comma, ","),
    ];
    let accents = [
        key(&[mark("´")], Key::E, "´"),
        key(&[insert("é")], Key::E, "e"),
        key(&[mark("´")], Key::E, "´"),
        key(&[insert("´"), insert("x")], Key::X, "x"),
        key(&[mark("´")], Key::E, "´"),
        key(&[mark("")], Key::Backspace, ""),
        // Emptied by a commit of nothing.
        key(&[mark("´")], Key::E, "´"),
        key(&[insert("")], Key::Backspace, ""),
        key(&[insert("y")], Key::Y, "y"),
    ];
    for (keys, text) in [
        (&moved[..], "가비."),
        (&japanese, "日本。ご"),
        (&chinese, "你好，"),
        (&accents, "é´xy"),
    ] {
        for at_once in [1, 2] {
            let (mut h, mut mac) = fields(["", ""]);
            mac.types(&mut h, keys, at_once);
            assert_eq!(h.state()[0], text, "{at_once}");
        }
    }
    // A candidate is picked with the pointer in the window of the input method, between two keys.
    let (mut h, mut mac) = fields(["", ""]);
    mac.types(&mut h, &chinese[..2], 1);
    mac.ask(&[insert("你")]);
    mac.draw(&mut h);
    mac.types(&mut h, &[key(&[insert("。")], Key::Period, ".")], 1);
    assert_eq!(h.state()[0], "你。");
}

#[test]
fn the_input_source_can_change_in_the_middle_of_a_syllable() {
    let (mut h, mut mac) = fields(["", ""]);
    mac.types(&mut h, &korean("한"), 1);
    // The input method commits when it is left. Then comes a letter from another one.
    mac.ask(&[insert("한")]);
    mac.draw(&mut h);
    mac.switched();
    mac.types(&mut h, &[Stroke(vec![insert("a")], Key::A, "a")], 1);
    assert_eq!(h.state()[0], "한a");
    mac.switched();
    mac.types(&mut h, &korean("글)"), 1);
    assert_eq!(h.state()[0], "한a글)");
    // Switched over without a commit, the text goes on in the other mode.
    mac.types(&mut h, &[Stroke(vec![mark("か")], Key::A, "a")], 1);
    mac.switched();
    mac.types(&mut h, &[Stroke(vec![mark("かb")], Key::B, "b")], 1);
    assert_eq!(h.state()[0], "한a글)かb");
}

#[test]
fn a_click_finishes_the_syllable_where_it_is() {
    for (place, texts) in [
        // Before the text, within it, behind it, in the other field, beside both.
        (0, ["ㄴab하", ""]),
        (1, ["aㄴb하", ""]),
        (2, ["abㄴ하", ""]),
        (3, ["ab하ㄴ", ""]),
        (4, ["ab하", "ㄴ"]),
        (5, ["ab하", ""]),
    ] {
        let (mut h, mut mac) = fields(["", ""]);
        mac.types(&mut h, &korean("ab하"), 1);
        assert_eq!(h.state()[0], "ab하");
        let rect = |field| h.ctx.read_response(field).unwrap().rect;
        let pos = match place {
            0 => rect(first()).left_top() + egui::vec2(1., 8.),
            1 | 2 => {
                let font = egui::TextStyle::Body.resolve(&h.ctx.style());
                let width = h.ctx.fonts(|f| {
                    let before = &"ab"[..place];
                    f.layout_no_wrap(before.into(), font, egui::Color32::BLACK)
                        .size()
                        .x
                });
                rect(first()).left_top() + egui::vec2(4. + width, 8.)
            }
            3 => rect(first()).right_top() + egui::vec2(-5., 8.),
            4 => rect(second()).center(),
            _ => egui::pos2(390., 290.),
        };
        // The next letter would belong to the syllable.
        let next = if mac.click(&mut h, pos) { "한" } else { "ㄴ" };
        let typing = h.ctx.memory(|m| m.focused().is_some());
        assert_eq!(typing, place != 5);
        if typing {
            mac.types(&mut h, &[Stroke(vec![mark(next)], Key::N, "n")], 1);
        }
        assert_eq!(*h.state(), texts, "{place}");
        // The field gets the keyboard back without a click. What was composed is not selected.
        if place > 3 {
            h.ctx.memory_mut(|m| m.request_focus(first()));
            mac.draw(&mut h);
            mac.types(&mut h, &korean("나"), 1);
            assert_eq!(h.state()[0], "ab하나", "{place}");
        }
    }
    // Nothing is composed: a click is a click.
    let (mut h, mut mac) = fields(["", ""]);
    mac.types(&mut h, &korean("한 "), 1);
    assert!(mac.click(&mut h, egui::pos2(390., 290.)));
}

#[test]
fn another_field_gets_the_keyboard_without_the_syllable() {
    let (mut h, mut mac) = fields(["", "all of it"]);
    mac.types(&mut h, &korean("하"), 1);
    // A dialog opens, say, with its text selected.
    h.ctx.memory_mut(|m| m.request_focus(second()));
    select(&h.ctx, second(), [0, 9]);
    // Whatever becomes of the syllable, it takes nothing away here.
    mac.adapter.on_ime(&Ime::Preedit(String::new(), None));
    mac.draw(&mut h);
    assert_eq!(*h.state(), ["하", "all of it"]);
    assert_eq!(selected(&h.ctx, second()), 0..9);

    for (typed, text) in [("라", "하라"), ("⌫라", "라")] {
        let (mut h, mut mac) = fields(["", "all of it"]);
        mac.types(&mut h, &korean("하"), 1);
        h.ctx.memory_mut(|m| m.request_focus(second()));
        select(&h.ctx, second(), [0, 9]);
        mac.draw(&mut h);
        assert!(!mac.marked, "the input method has to forget the syllable");
        mac.draw(&mut h);
        assert_eq!(selected(&h.ctx, second()), 0..9);
        mac.types(&mut h, &korean("나."), 1);
        assert_eq!(*h.state(), ["하", "나."]);
        // The dialog closes.
        h.ctx.memory_mut(|m| m.request_focus(first()));
        mac.types(&mut h, &korean(typed), 1);
        assert_eq!(h.state()[0], text);
    }
}

/// egui-winit 0.32.3 as it is published.
fn published(sent: &[Ime]) -> Vec<Event> {
    let (mut events, mut enabled) = (vec![], false);
    for ime in sent {
        if matches!(ime, Ime::Enabled | Ime::Preedit(_, Some(_))) && !enabled {
            events.push(ImeEvent::Enabled);
            enabled = true;
        }
        match ime {
            Ime::Enabled => continue,
            Ime::Preedit(text, Some(_)) => {
                events.push(ImeEvent::Preedit(text.clone()));
                continue;
            }
            Ime::Commit(text) => events.push(ImeEvent::Commit(text.clone())),
            Ime::Preedit(_, None) | Ime::Disabled => {}
        }
        events.push(ImeEvent::Disabled);
        enabled = false;
    }
    events.into_iter().map(Event::Ime).collect()
}

#[test]
fn terminals_and_other_systems_get_the_events_of_the_original() {
    let typed = "한글) 가ㅎ⌫나.";
    let sent = |mac: &mut Mac, typed| {
        korean(typed).iter().for_each(|key| mac.key(key));
        let mut events = std::mem::take(&mut mac.adapter.egui_input_mut().events);
        events.retain(|event| matches!(event, Event::Ime(_)));
        assert!(!mac.adapter.leave_composition(true));
        (events, published(&std::mem::take(&mut mac.sent)))
    };
    let (h, mut mac) = fields(["", ""]);
    let (events, original) = sent(&mut mac, typed);
    assert_ne!(events, original);
    // So does a field for syllables alone.
    let (events, original) = sent(&mut mac, "한글\n");
    assert_eq!(events, original);
    for os in [OperatingSystem::Windows, OperatingSystem::Nix] {
        h.ctx.set_os(os);
        let (events, original) = sent(&mut mac, typed);
        assert_eq!(events, original, "{os:?}");
        // X11 can empty a composition with a cursor in it, too.
        mac.send(Ime::Preedit("ㅎ".into(), Some((3, 3))));
        mac.send(Ime::Preedit(String::new(), Some((0, 0))));
        mac.send(Ime::Preedit(String::new(), None));
        let (events, original) = sent(&mut mac, ".");
        assert_eq!(events, original, "{os:?}");
        mac.send(Ime::Preedit(String::new(), Some((0, 0))));
        mac.send(Ime::Preedit(String::new(), None));
        mac.send(Ime::Commit("하".into()));
        let (events, original) = sent(&mut mac, ".");
        assert_eq!(events, original, "{os:?}");
    }
    h.ctx.set_os(OperatingSystem::Mac);
    h.ctx
        .memory_mut(|m| m.request_focus(Id::new("a terminal draws what is composed itself")));
    let (events, original) = sent(&mut mac, typed);
    assert_eq!(events, original);
}

/// A window on Linux or Windows, whose input method leaves the key that ends a syllable to it.
struct Other {
    h: Harness<'static, [String; 2]>,
    mac: Mac,
    syllable: Syllable,
    now: Instant,
}

impl Other {
    /// `acts` if Enter does something of its own in the field with several lines.
    fn new(field: Id, acts: bool) -> Self {
        let mut h = Harness::builder()
            .with_size(egui::vec2(400., 300.))
            .build_ui_state(
                move |ui, [one, two]: &mut [String; 2]| {
                    if acts {
                        crate::text_menu::enter_acts(ui.ctx());
                    }
                    ui.add(TextEdit::multiline(one).id(first()));
                    ui.add(TextEdit::singleline(two).id(second()));
                },
                Default::default(),
            );
        crate::text_menu::install(&h.ctx);
        h.ctx.memory_mut(|m| m.request_focus(field));
        h.run_steps(2);
        let mac = Mac::new(&h.ctx);
        h.ctx.set_os(OperatingSystem::Nix);
        Self {
            h,
            mac,
            syllable: Syllable::None,
            now: Instant::now(),
        }
    }

    fn ime(&mut self, ime: Ime) {
        self.syllable.on_ime(&self.h.ctx, &ime, self.now);
        self.mac.send(ime);
    }

    fn compose(&mut self) {
        self.ime(Ime::Preedit("한".into(), Some((3, 3))));
        self.draw(1);
    }

    fn commit(&mut self) {
        self.ime(Ime::Preedit(String::new(), None));
        self.ime(Ime::Commit("한".into()));
    }

    fn key(&mut self, key: Key, pressed: bool) {
        let ctx = &self.h.ctx;
        if !(self.syllable).takes(ctx, key, pressed, Modifiers::NONE, self.now) {
            let events = &mut self.mac.adapter.egui_input_mut().events;
            events.push(Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            });
        }
    }

    fn press(&mut self, key: Key) {
        self.key(key, true);
    }

    /// Lets the key go, and presses it once more after a while.
    fn again(&mut self, key: Key) {
        self.key(key, false);
        self.now += Duration::from_millis(200);
        self.press(key);
        self.draw(1);
    }

    /// A frame that takes so many milliseconds.
    fn draw(&mut self, took: u64) {
        let events = std::mem::take(&mut self.mac.adapter.egui_input_mut().events);
        self.h.input_mut().events.extend(events);
        self.h.step();
        self.now += Duration::from_millis(took);
        self.syllable.drawn(self.now);
    }

    /// The text of the field, and whether it still has the keyboard, which Enter and Escape take.
    fn is(&self, field: Id, text: &str, kept: bool, what: &str) {
        let at = usize::from(field == second());
        assert_eq!(self.h.state()[at], text, "{what}");
        assert_eq!(self.h.ctx.memory(|m| m.has_focus(field)), kept, "{what}");
    }
}

/// Where the keys of an input method come. All of them end the syllable "한".
type Order = fn(&mut Other, Key);
const ORDERS: [(&str, Order); 5] = [
    ("in the frame of the text", |w, key| {
        w.compose();
        w.commit();
        w.press(key);
        w.draw(1);
    }),
    ("after a slow frame with the text", |w, key| {
        w.compose();
        w.commit();
        w.draw(400);
        w.press(key);
        w.draw(1);
    }),
    ("with its cursor hidden", |w, key| {
        w.ime(Ime::Preedit("한".into(), None));
        w.draw(1);
        w.commit();
        w.press(key);
        w.draw(1);
    }),
    ("before the text, as on Windows", |w, key| {
        w.compose();
        w.press(key);
        w.draw(1);
        w.commit();
        w.draw(1);
    }),
    ("before the text and after it", |w, key| {
        w.compose();
        w.press(key);
        w.draw(400);
        w.commit();
        w.press(key);
        w.draw(1);
    }),
];

#[test]
fn the_key_that_ends_a_syllable_submits_and_closes_nothing() {
    for (what, order) in ORDERS {
        for key in [Key::Enter, Key::Escape] {
            let mut w = Other::new(second(), false);
            order(&mut w, key);
            w.is(second(), "한", true, what);
            // Held down, it stays the same key.
            w.now += Duration::from_millis(400);
            w.press(key);
            w.draw(1);
            w.is(second(), "한", true, what);
            w.again(key);
            w.is(second(), "한", false, what);
        }
        // A field with several lines that sends with Enter.
        let mut w = Other::new(first(), true);
        order(&mut w, Key::Enter);
        w.is(first(), "한", true, what);
    }
}

/// A key pressed for itself is not held back, and a syllable that never ends holds back one.
#[test]
fn an_enter_after_a_syllable_submits() {
    let mut w = Other::new(second(), false);
    w.compose();
    w.commit();
    w.press(Key::Space);
    w.press(Key::Enter);
    w.draw(1);
    w.is(second(), "한", false, "after a space");

    let mut w = Other::new(second(), false);
    w.compose();
    w.commit();
    w.draw(1);
    w.now += Duration::from_millis(200);
    w.press(Key::Enter);
    w.draw(1);
    w.is(second(), "한", false, "a moment later");

    // The input method kept the Space that ended it.
    let mut w = Other::new(second(), false);
    w.compose();
    w.commit();
    w.draw(1);
    w.key(Key::Space, false);
    w.press(Key::Enter);
    w.draw(1);
    w.is(second(), "한", false, "after a space of the input method");

    let mut w = Other::new(second(), false);
    w.compose();
    w.press(Key::Enter);
    w.draw(1);
    w.again(Key::Enter);
    assert!(!w.h.ctx.memory(|m| m.has_focus(second())));
}

/// winit holds back the key that ends a syllable. It hands on one that the input method has no
/// use for, also in the middle of a syllable, and never says that the syllable is over.
#[test]
fn on_a_mac_every_key_that_comes_is_for_the_window() {
    let ctx = Context::default();
    ctx.set_os(OperatingSystem::Mac);
    let (mut syllable, now) = (Syllable::None, Instant::now());
    syllable.on_ime(&ctx, &Ime::Preedit("한".into(), Some((3, 3))), now);
    assert!(!syllable.takes(&ctx, Key::Enter, true, Modifiers::NONE, now));
}

#[test]
fn an_enter_that_ends_a_syllable_still_writes_a_line() {
    for (what, order) in ORDERS {
        let mut w = Other::new(first(), false);
        order(&mut w, Key::Enter);
        // Windows may not send the key once more. The text comes first in any case.
        let text = if what.ends_with("as on Windows") {
            "한"
        } else {
            "한\n"
        };
        w.is(first(), text, true, what);
        // Closing is another matter.
        let mut w = Other::new(first(), false);
        order(&mut w, Key::Escape);
        w.is(first(), "한", true, what);
    }
}

/// Also one in the place of a chat, whose message field had the same id.
#[test]
fn a_terminal_gets_every_key_but_the_menu_key() {
    let mut w = Other::new(second(), false);
    let compose = |w: &mut Other| w.ime(Ime::Preedit("한".into(), Some((3, 3))));
    for key in [Key::Enter, Key::Escape] {
        for terminal in [true, false] {
            let ctx = w.h.ctx.clone();
            compose(&mut w);
            if terminal {
                let _ = ctx.run(Default::default(), |ctx| {
                    egui_winit::keys::for_a_program(ctx, second());
                });
            }
            ctx.memory_mut(|m| m.request_focus(second()));
            assert_eq!(menu(&ctx).is_none(), terminal);
            let takes = (w.syllable).takes(&ctx, key, true, Modifiers::NONE, w.now);
            assert_eq!(takes, !terminal);
            // The field is back.
            w.draw(1);
        }
    }
}
