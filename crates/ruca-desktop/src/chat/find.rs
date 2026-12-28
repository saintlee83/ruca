//! Find across one conversation or group room. Keep counts per matching turn and fetch just
//! the ordinary history page containing the selected occurrence.

use super::{
    HISTORY_PAGE, Job, Store, Turn, Uuid, as_shown, controls, decided, steers::pieces, steps::Step,
    theme,
};
use crate::focus;
use crate::icons::Icon;
use crate::markdown::search_text as reply_text;
use eframe::egui::{self, Key, Modifiers, Ui};
use regex::{Regex, RegexBuilder};
use ruca_sessions::chat::Chats;
use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    io,
    ops::Range,
    sync::Arc,
    time::{Duration, Instant},
};

const DEBOUNCE: Duration = Duration::from_millis(100);

fn reply_count(body: &str, pattern: &Regex) -> usize {
    pattern.find_iter(&reply_text(body, false)).count()
}

fn notice_count(steps: &[Step], pattern: &Regex) -> usize {
    let notices = steps.iter().filter(|step| step.notice.is_some());
    let count = |step| pattern.find_iter(&decided::said(step)).count();
    notices.map(count).sum()
}

// Only messages currently on screen or being navigated to need geometry.
// Each fragment is relative to the top-left of the message, so scrolling
// can reuse it without guessing which identical labels egui has culled.
struct Layout {
    frame: u64,
    size: egui::Vec2,
    width: f32,
    marks: Vec<(usize, egui::Rect)>,
}

#[derive(Clone, Copy)]
pub(super) enum Body<'a> {
    Prompt(&'a str),
    Reply(&'a str, &'a super::message::Message),
}

// The last answer may be streaming, including same-length OpenCode edits.
fn stamp(turn: u64, steps: &[Step], reply: &str) -> (u64, u64) {
    let mut hash = DefaultHasher::new();
    reply.hash(&mut hash);
    steps
        .iter()
        .filter(|s| s.steer.is_some() || s.notice.is_some())
        .count()
        .hash(&mut hash);
    (turn, hash.finish())
}

/// What is searched.
pub(super) enum Source {
    Chat(Uuid),
    /// A group, and one of its rooms.
    Room(Uuid, Uuid),
    /// All there is, as it is shown.
    Turns(Arc<Vec<Turn>>),
}

/// A room's messages take the place of turns: post `post` itself is part 0, and its answers
/// follow in the order they are shown. A post has at most 32.
pub(super) fn part(post: u64, part: usize) -> u64 {
    post * 64 + part as u64
}

/// The post a room's message belongs to.
pub(super) fn post(message: u64) -> u64 {
    message / 64
}

struct Row {
    turn: u64,
    /// Cursor of this 25-turn page. Turn numbers are shared by all chats.
    before: Option<u64>,
    first: usize,
    /// The matches in each of its messages, in the order they are shown: see
    /// [`super::steers::answer_part`].
    parts: Vec<usize>,
}

impl Row {
    fn count(&self) -> usize {
        self.parts.iter().sum()
    }
}

struct Results {
    pattern: Regex,
    rows: Vec<Row>,
    total: usize,
    tail: Option<(u64, u64)>,
}

impl Results {
    fn scan(
        chats: &Chats,
        source: Source,
        query: &str,
        canceled: impl Fn() -> bool,
    ) -> io::Result<Self> {
        let pattern = RegexBuilder::new(&regex::escape(query))
            .case_insensitive(true)
            .build()
            .map_err(io::Error::other)?;
        let mut rows = Vec::new();
        let mut keep = |turn, before, parts: Vec<usize>| {
            if parts.iter().any(|count| *count > 0) {
                rows.push(Row {
                    turn,
                    before,
                    first: 0,
                    parts,
                });
            }
        };
        let counts = |prompt: &str, steps: &[Step], reply: &str| {
            let mut parts = vec![pattern.find_iter(&as_shown(prompt)).count()];
            for piece in pieces(steps, reply) {
                parts.push(notice_count(&steps[piece.steps.clone()], &pattern));
                parts.push(reply_count(piece.answer, &pattern));
                let steer = |step: &Step| pattern.find_iter(&as_shown(&step.target)).count();
                parts.push(piece.steer.map_or(0, steer));
            }
            parts
        };
        let mut tail = None;
        let mut before = None;
        let mut page = 0;
        let id = match source {
            Source::Chat(id) => id,
            Source::Room(group, room) => {
                chats.visit_group_messages(group, room, |post, text, answers| {
                    if canceled() {
                        return false;
                    }
                    keep(part(post, 0), None, vec![pattern.find_iter(text).count()]);
                    for (index, answer) in answers.iter().enumerate() {
                        let count = reply_count(answer, &pattern);
                        keep(part(post, index + 1), None, vec![0, count]);
                    }
                    true
                })?;
                return Ok(Self::of(pattern, rows, None));
            }
            Source::Turns(turns) => {
                for turn in turns.iter().take_while(|_| !canceled()) {
                    let parts = counts(&turn.prompt, &turn.steps, &turn.answer);
                    keep(turn.number, None, parts);
                }
                return Ok(Self::of(pattern, rows, None));
            }
        };
        chats.visit_messages(id, |turn, prompt, steps, reply| {
            if canceled() {
                return false;
            }
            tail.get_or_insert_with(|| stamp(turn, steps, reply));
            keep(turn, before, counts(prompt, steps, reply));
            page += 1;
            if page == HISTORY_PAGE {
                before = Some(turn);
                page = 0;
            }
            true
        })?;
        rows.reverse();
        Ok(Self::of(pattern, rows, tail))
    }

    fn of(pattern: Regex, mut rows: Vec<Row>, tail: Option<(u64, u64)>) -> Self {
        let mut total = 0;
        for row in &mut rows {
            row.first = total;
            total += row.count();
        }
        Self {
            pattern,
            rows,
            total,
            tail,
        }
    }

    fn at(&self, index: usize) -> Option<&Row> {
        self.rows.get(
            self.rows
                .partition_point(|row| row.first + row.count() <= index),
        )
    }
}

#[derive(Default)]
pub(super) struct Find {
    pub(super) open: bool,
    focus: bool,
    query: String,
    due: Option<Instant>,
    // The worker holds a weak reference, so closing, changing query or
    // switching chats stops a superseded read at the next row.
    pending: Option<(Arc<()>, Job<Results>)>,
    results: Option<Results>,
    error: Option<String>,
    index: usize,
    reveal: bool,
    stale: bool,
    layouts: HashMap<(u64, usize, usize), Layout>,
}

impl Find {
    /// A different typeface can move glyphs without changing the body bounds.
    pub(super) fn restyle(&mut self) {
        self.layouts.clear();
        if self.open && self.total() > 0 {
            self.reveal = true;
        }
    }

    pub(super) fn open(&mut self) {
        self.focus = true;
        if !self.open {
            self.open = true;
            self.changed();
        }
    }

    pub(super) fn close(&mut self) {
        *self = Self {
            query: std::mem::take(&mut self.query),
            ..Default::default()
        };
    }

    /// What is searched has changed: count again, keeping the place.
    pub(super) fn stale(&mut self) {
        self.stale = true;
    }

    fn changed(&mut self) {
        self.index = 0;
        self.results = None;
        self.layouts.clear();
        self.pending = None;
        self.reveal = false;
        self.error = None;
        self.due = None;
        if self.query.len() > 2048 {
            self.error = Some("Search text exceeds 2 KiB.".to_owned());
        } else if !self.query.trim().is_empty() {
            self.due = Some(Instant::now() + DEBOUNCE);
        }
    }

    pub(super) fn refresh(
        &mut self,
        chats: &Chats,
        id: Uuid,
        latest: Option<&Turn>,
    ) -> io::Result<()> {
        if let Some(results) = &self.results
            && self.pending.is_none()
            && self.due.is_none()
        {
            let mut tail = latest.map(|t| stamp(t.number, &t.steps, &t.answer));
            if tail.is_none() {
                // The page in view may not include the conversation's tail.
                chats.visit_messages(id, |turn, _, steps, reply| {
                    tail = Some(stamp(turn, steps, reply));
                    false
                })?;
            }
            if tail != results.tail {
                self.due = Some(Instant::now());
            }
        }
        Ok(())
    }

    fn update(
        &mut self,
        ctx: &egui::Context,
        sessions: &Store,
        source: Option<Source>,
        anchor: u64,
    ) {
        if self.stale && self.results.is_some() && self.pending.is_none() && self.due.is_none() {
            self.due = Some(Instant::now());
        }
        if let Some(at) = self.due {
            if at > Instant::now() {
                ctx.request_repaint_after(at.saturating_duration_since(Instant::now()));
                return;
            }
            self.due = None;
            let Some(source) = source else { return };
            self.stale = false;
            let sessions = sessions.clone();
            let query = self.query.clone();
            let token = Arc::new(());
            let lease = Arc::downgrade(&token);
            let task = Job::start(ctx, move || {
                Results::scan(&sessions.chats()?, source, &query, || {
                    lease.strong_count() == 0
                })
            });
            self.pending = Some((token, task));
        }
        if let Some(result) = self.pending.as_ref().and_then(|(_, job)| job.poll()) {
            self.pending = None;
            match result {
                Ok(found) => {
                    // Start on the current page if possible. Later turns append
                    // to the count without moving the reader on every token.
                    if self.total() == 0 || self.index >= found.total {
                        self.index = found
                            .rows
                            .iter()
                            .find(|r| r.turn >= anchor)
                            .map_or(0, |row| row.first);
                        self.reveal = found.total > 0;
                    }
                    self.layouts.clear();
                    self.results = Some(found);
                    self.error = None;
                }
                Err(e) => {
                    self.results = None;
                    self.error = Some(e.to_string());
                    self.reveal = false;
                }
            }
        }
    }

    fn total(&self) -> usize {
        self.results.as_ref().map_or(0, |r| r.total)
    }

    fn step(&mut self, forward: bool) {
        let count = self.total();
        if count > 0 {
            self.index = if forward {
                (self.index + 1) % count
            } else if self.index == 0 {
                count - 1
            } else {
                self.index - 1
            };
            self.reveal = true;
        }
    }

    /// The turn to reveal and the history cursor for it. The request stays
    /// live until the corresponding message has actually been drawn.
    pub(super) fn destination(&self) -> Option<(u64, Option<u64>)> {
        if !self.reveal {
            return None;
        }
        let row = self.results.as_ref()?.at(self.index)?;
        Some((row.turn, row.before))
    }

    pub(super) fn bar(
        &mut self,
        ui: &mut Ui,
        sessions: &Store,
        source: Option<Source>,
        anchor: u64,
        composer: egui::Id,
    ) {
        let frame = ui.ctx().cumulative_frame_nr();
        self.layouts
            .retain(|_, layout| frame.saturating_sub(layout.frame) <= 1);
        let field = composer.with("chat-find");
        if std::mem::take(&mut self.focus) {
            ui.memory_mut(|m| m.request_focus(field));
            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), field) {
                use egui::text::{CCursor, CCursorRange};
                state.cursor.set_char_range(Some(CCursorRange::two(
                    CCursor::new(0),
                    CCursor::new(self.query.chars().count()),
                )));
                state.store(ui.ctx(), field);
            }
        }
        let focused = ui.memory(|m| m.has_focus(field));
        let composing = ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Ime(_))));
        // The message box of a pane's chat is not in this column.
        let here = !focus::elsewhere(ui.ctx(), ui.max_rect());
        let ours = ui.memory(|m| {
            let nobody = m.focused().is_none();
            let had = |id| m.has_focus(id) || nobody && m.had_focus_last_frame(id);
            had(field) || had(composer) || nobody && here
        });
        let escape = ours
            && !composing
            && !focus::in_menu(ui.ctx())
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        let mut close = false;
        controls::bar(ui, 32.0, 8.0, theme::palette(ui.ctx()).card, |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let mut step = None;
            if focused && !composing {
                ui.input_mut(|i| {
                    if i.consume_key(Modifiers::SHIFT, Key::Enter) {
                        step = Some(false);
                    } else if i.consume_key(Modifiers::NONE, Key::Enter) {
                        step = Some(true);
                    }
                });
            }
            let input = ui.add(
                egui::TextEdit::singleline(&mut self.query)
                    .id(field)
                    .hint_text("Find in chat")
                    .desired_width((ui.available_width() - 165.0).clamp(50.0, 240.0)),
            );
            if input.changed() {
                self.changed();
            }
            self.update(ui.ctx(), sessions, source, anchor);
            if let Some(forward) = step {
                self.step(forward);
            }
            let n = self.total();
            let told = |ui: &mut Ui, text: egui::RichText| {
                let label = ui.label(text.clone().weak());
                controls::say_label(&label, ui, text.text());
                label
            };
            if let Some(error) = &self.error {
                told(ui, egui::RichText::new("Search incomplete").small()).on_hover_text(error);
            } else if n > 0 {
                told(ui, format!("{}/{n}", self.index + 1).into());
            } else if self.due.is_some() || self.pending.is_some() {
                told(ui, "Searching…".into());
            } else if !self.query.trim().is_empty() {
                told(ui, "No results".into());
            }
            ui.add_enabled_ui(n > 0, |ui| {
                for (forward, icon, label, hint) in [
                    (
                        false,
                        Icon::ChevronUp,
                        "Previous match",
                        "Previous match (Shift+Enter)",
                    ),
                    (true, Icon::ChevronDown, "Next match", "Next match (Enter)"),
                ] {
                    if controls::small_icon_button_tip(ui, icon, label, hint).clicked() {
                        self.step(forward);
                        input.request_focus();
                    }
                }
            });
            close =
                controls::small_icon_button_tip(ui, Icon::Close, "Close find", "Close find (Esc)")
                    .clicked();
        });
        if escape || close {
            self.close();
            if focused || close {
                ui.memory_mut(|m| m.request_focus(composer));
            }
        }
    }
}

impl Find {
    fn row(&self, turn: u64) -> Option<&Row> {
        let rows = &self.results.as_ref()?.rows;
        rows.binary_search_by_key(&turn, |r| r.turn)
            .ok()
            .map(|i| &rows[i])
    }

    /// The message with the match it is at, by its turn and part, until that has been shown.
    pub(super) fn leads_to(&self) -> Option<(u64, usize)> {
        let row = self
            .results
            .as_ref()
            .filter(|_| self.reveal)?
            .at(self.index)?;
        let mut before = self.index - row.first;
        let part = row.parts.iter().position(|count| {
            let here = before < *count;
            before = before.saturating_sub(*count);
            here
        });
        Some((row.turn, part?))
    }

    pub(super) fn expand(&self, turn: u64, part: usize) -> bool {
        self.row(turn)
            .is_some_and(|row| row.parts.get(part).is_some_and(|count| *count > 0))
    }

    /// The matches of a part, by their number in the chat.
    fn matches(&self, turn: u64, part: usize) -> Range<usize> {
        let Some(row) = self.row(turn) else {
            return 0..0;
        };
        let first = row.first + row.parts.iter().take(part).sum::<usize>();
        first..first + row.parts.get(part).copied().unwrap_or(0)
    }

    pub(super) fn message(
        &mut self,
        ui: &mut Ui,
        turn: u64,
        part: usize,
        body: Body<'_>,
        draw: impl FnMut(&mut Ui) -> egui::Response,
    ) -> egui::Response {
        let matches = self.matches(turn, part);
        self.marked(ui, (turn, part, 0), matches, body, draw)
    }

    /// The row of what the agent program decided by itself. Those of a piece are one part:
    /// `earlier` are the piece's steps before this one.
    pub(super) fn notice(
        &mut self,
        ui: &mut Ui,
        turn: u64,
        part: usize,
        earlier: &[Step],
        step: &Step,
    ) {
        let mut matches = self.matches(turn, part);
        if let Some(found) = &self.results
            && !matches.is_empty()
        {
            matches.start += notice_count(earlier, &found.pattern);
            matches.end = matches.start + notice_count(std::slice::from_ref(step), &found.pattern);
        }
        let key = (turn, part, earlier.len());
        let said = decided::said(step);
        let draw = |ui: &mut Ui| decided::row(ui, step);
        self.marked(ui, key, matches, Body::Prompt(&said), draw);
    }

    /// Paint over the existing text, preserving Markdown, links and selection.
    /// Scope the marks to the body so a timestamp, toolbar or tool output
    /// cannot become a match.
    fn marked(
        &mut self,
        ui: &mut Ui,
        key: (u64, usize, usize),
        matches: Range<usize>,
        body: Body<'_>,
        mut draw: impl FnMut(&mut Ui) -> egui::Response,
    ) -> egui::Response {
        if matches.is_empty() {
            return draw(ui);
        }
        let active = (matches.contains(&self.index)).then(|| self.index - matches.start);
        if let Body::Reply(_, message) = body {
            message.unfold();
        }
        let pattern = &self.results.as_ref().unwrap().pattern;
        let bounds = ui.available_rect_before_wrap();
        let response = draw(ui);
        let clip = ui.clip_rect();
        let visible = response.rect.intersects(clip);
        if !(visible || active.is_some() && self.reveal) {
            return response;
        }

        // Measure the entire body on a discarded layer. In a long reply the
        // paint list for the visible slice alone loses the source positions
        // of repeated words. Use this one layout for fills, outlines and jumps.
        let size = response.rect.size();
        let width = bounds.width();
        let frame = ui.ctx().cumulative_frame_nr();
        if self
            .layouts
            .get(&key)
            .is_none_or(|l| l.width != width || l.size != size)
        {
            let layer =
                egui::LayerId::new(egui::Order::Background, ui.id().with(("find-measure", key)));
            let mut measure = Ui::new(
                ui.ctx().clone(),
                layer.id,
                egui::UiBuilder::new()
                    .layer_id(layer)
                    .layout(*ui.layout())
                    .style(ui.style().clone())
                    .max_rect(bounds)
                    .disabled(),
            );
            measure.set_clip_rect(egui::Rect::EVERYTHING);
            // A screen reader would meet the text twice in this pass.
            let ctx = ui.ctx();
            ctx.accesskit_node_builder(layer.id, |node| node.set_hidden());
            let drawn = ctx.with_accessibility_parent(layer.id, || draw(&mut measure));
            let origin = drawn.rect.min;
            let list = ui.ctx().graphics_mut(|g| std::mem::take(g.entry(layer)));
            let rendered;
            let source = match body {
                Body::Prompt(text) => text,
                Body::Reply(raw, _) => {
                    rendered = reply_text(raw, false);
                    &rendered
                }
            };
            let mut fragments = Vec::new();
            marks(&list, source, pattern, |n, rect| {
                fragments.push((n, rect.translate(-origin.to_vec2())));
            });
            self.layouts.insert(
                key,
                Layout {
                    frame,
                    size,
                    width,
                    marks: fragments,
                },
            );
        }
        let layout = self.layouts.get_mut(&key).unwrap();
        layout.frame = frame;
        let origin = response.rect.min.to_vec2();
        let scrollers = match body {
            Body::Reply(_, message) => message.scrollers(),
            Body::Prompt(_) => Vec::new(),
        };
        if let Some(which) = active
            && self.reveal
        {
            let point = layout
                .marks
                .iter()
                .find(|(n, _)| *n == which)
                .map_or(response.rect, |(_, rect)| rect.translate(origin));
            if let Some(scroll) = scrollers.iter().find(|scroll| scroll.contains(point)) {
                scroll.reveal(ui.ctx(), point);
            }
            ui.scroll_to_rect(point, Some(egui::Align::Center));
            self.reveal = false;
        }
        if visible {
            let gold = egui::Color32::from_rgb(0xfa, 0xcc, 0x15).gamma_multiply(0.28);
            let warning = theme::palette(ui.ctx()).status_warning;
            for &(n, mark) in &layout.marks {
                let mut rect = mark.translate(origin);
                if let Some(scroll) = scrollers.iter().find(|scroll| scroll.contains(rect)) {
                    rect = scroll.visible(rect);
                }
                if !rect.is_positive() || !clip.intersects(rect) {
                    continue;
                }
                ui.painter().rect_filled(rect, 2.0, gold);
                if active == Some(n) {
                    ui.painter().rect_stroke(
                        rect.expand(1.0),
                        2.0,
                        (1.5, warning),
                        egui::StrokeKind::Outside,
                    );
                }
            }
        }
        response
    }
}

/// Turn non-overlapping byte matches into one rectangle per wrapped line.
/// Walk glyphs once, even for a one-letter query in a large code block.
fn marks(
    list: &egui::layers::PaintList,
    source: &str,
    pattern: &Regex,
    mut emit: impl FnMut(usize, egui::Rect),
) {
    let mut found = pattern.find_iter(source).enumerate().peekable();
    let mut cursor = 0;
    for shape in list.all_entries() {
        let egui::Shape::Text(text) = &shape.shape else {
            continue;
        };
        let run = text.galley.text();
        // Consume labels in order, skipping the paragraph separators in
        // the projection and decorative controls in the paint list. Never
        // seek forward to a different occurrence with the same words.
        if run.is_empty() || run == "\n" || text.galley.job.halign == egui::Align::RIGHT {
            continue;
        }
        let mut remaining = &source[cursor..];
        if !remaining.starts_with(run) {
            remaining = remaining.trim_start_matches('\n');
        }
        if !remaining.starts_with(run) {
            continue;
        }
        let mut byte = source.len() - remaining.len();
        cursor = byte + run.len();
        while found.peek().is_some_and(|(_, hit)| hit.end() <= byte) {
            found.next();
        }
        for row in &text.galley.rows {
            if found.peek().is_none_or(|(_, hit)| hit.start() >= cursor) {
                break;
            }
            let mut mark = egui::Rect::NOTHING;
            let origin = text.pos.to_vec2() + row.pos.to_vec2();
            for glyph in &row.glyphs {
                let Some(&(n, hit)) = found.peek() else { break };
                if byte >= hit.start() {
                    mark = mark.union(glyph.logical_rect());
                }
                byte += glyph.chr.len_utf8();
                if byte >= hit.end() {
                    emit(n, mark.translate(origin));
                    mark = egui::Rect::NOTHING;
                    found.next();
                }
            }
            // A single hit can continue on the next line or in the next
            // styled label. Advance its index only at its final glyph.
            if mark.is_positive()
                && let Some(&(n, _)) = found.peek()
            {
                emit(n, mark.translate(origin));
            }
            byte += usize::from(row.ends_with_newline);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::{Chat, Provider};
    use egui_kittest::{Harness, kittest::Queryable};

    /// A real imported chat, spanning three pages. The oldest prompt and
    /// reply each run well past the height of the window.
    fn transcript(chats: &Chats, root: &std::path::Path, count: usize) -> io::Result<Uuid> {
        let file = root.join("find.jsonl");
        let mut lines = String::from(
            r#"{"type":"session_meta","timestamp":1,"payload":{"id":"1fa59a12-b52f-4e13-b03a-90db40a92038"}}"#,
        );
        for i in 1..=count {
            let prompt = match i {
                1 => format!("Needle\n{}needle", "line\n".repeat(64)),
                29 => "find NEEDLE".into(),
                _ => format!("question {i}"),
            };
            let reply = match i {
                1 => format!(
                    "**needle**\n\n{}\n\n`Needle`",
                    "markdown body\n\n".repeat(64)
                ),
                // The visible "hello" must keep its own offset even when
                // identical labels higher up have been culled by the viewport.
                55 => format!(
                    "{}**hello** world. [hello](https://hidden.example) *world*",
                    "**hello** there\n\n".repeat(64)
                ),
                56 => "[nEEdle](https://example.com/needle)".into(),
                57 => "another needle".into(),
                _ => format!("reply {i}"),
            };
            for (kind, message) in [("user_message", prompt), ("agent_message", reply)] {
                lines.push('\n');
                lines.push_str(
                    &serde_json::json!({"type":"event_msg","timestamp":i+1,
                    "payload":{"type":kind,"message":message}})
                    .to_string(),
                );
            }
        }
        std::fs::write(&file, lines)?;
        chats.import(&file, Some(Provider::Codex), None, root)
    }

    #[test]
    fn replacing_a_query_cancels_the_old_read_and_blank_queries_do_not_scan() {
        let mut find = Find {
            query: "old".into(),
            ..Default::default()
        };
        find.open();
        let token = Arc::new(());
        let lease = Arc::downgrade(&token);
        find.pending = Some((
            token,
            Job::start(&egui::Context::default(), || Err(io::Error::other("stale"))),
        ));
        find.query = "  ".into();
        find.changed();
        assert!(lease.upgrade().is_none());
        assert!(find.pending.is_none() && find.due.is_none() && find.error.is_none());
        find.query = "한".repeat(700);
        find.changed();
        assert!(find.error.is_some() && find.due.is_none());
    }

    #[test]
    fn counts_visible_runs_without_destinations_or_markdown_delimiters() {
        let body = "한글 **Åb** [åB](https://ab/åb) ![åb](image)\n\n```rs\nÅb åB\n```";
        let count = |pattern| {
            reply_count(
                body,
                &RegexBuilder::new(pattern)
                    .case_insensitive(true)
                    .build()
                    .unwrap(),
            )
        };
        assert_eq!(count("åb"), 4);
        assert_eq!(count("https"), 0);
        assert_eq!(count(r"\*\*"), 0);
        assert_eq!(count("한글"), 1);
    }

    #[test]
    fn inline_styles_join_but_distinct_blocks_do_not() {
        let phrase = Regex::new("hello world").unwrap();
        for body in [
            "**hello** world",
            "hel*lo* wor~~ld~~",
            "[hello](https://example.com) `world`",
            "hello\n**world**",
            "hello&#32;world",
        ] {
            assert_eq!(reply_count(body, &phrase), 1, "{body:?}");
        }
        for body in [
            "hello\n\nworld",
            "hello  \nworld",
            "hello ![hidden](image)world",
            "- hello\n- world",
            "|hello|world|\n|---|---|",
        ] {
            assert_eq!(reply_count(body, &phrase), 0, "{body:?}");
        }
        assert_eq!(reply_count("**한**글", &Regex::new("한글").unwrap()), 1);
        assert_eq!(reply_count("**a**aa", &Regex::new("aa").unwrap()), 1);
    }

    fn wait(h: &mut Harness<'_, Chat>, status: &str) {
        for _ in 0..6_000 {
            h.run_steps(2);
            if h.query_by_label(status).is_some() && !h.state().find.reveal {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!(
            "waiting for {status}, got {:?} at {} of {}: {:?}",
            h.state().find.query,
            h.state().find.index,
            h.state().find.total(),
            h.state().find.error
        );
    }

    fn selected(h: &mut Harness<'_, Chat>, status: &str) -> Vec<egui::Rect> {
        wait(h, status);
        h.run_steps(3);
        let warning = theme::palette(&h.ctx).status_warning;
        let shapes = &h.output().shapes;
        let gold = egui::Color32::from_rgb(0xfa, 0xcc, 0x15).gamma_multiply(0.28);
        let mut painted = Vec::new();
        for shape in shapes {
            if let egui::Shape::Rect(rect) = &shape.shape
                && rect.stroke.color == warning
                && rect.stroke.width == 1.5
                && shape.clip_rect.intersects(rect.rect)
            {
                assert!(
                    shapes
                        .iter()
                        .any(|other| matches!(&other.shape, egui::Shape::Rect(found)
                    if found.fill == gold && found.rect.contains(rect.rect.center()))),
                    "missing highlight under match {status} at {:?}",
                    rect.rect
                );
                painted.push(rect.rect);
            }
        }
        assert!(
            !painted.is_empty(),
            "match {status} was not brought into view"
        );
        painted
    }

    #[test]
    fn find_selects_individual_matches_across_pages_and_keeps_the_draft() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let sessions = Store::at(root.path())?;
        let cwd = root.path().to_owned();
        let chats = sessions.chats()?;
        let id = transcript(&chats, &cwd, 56)?;
        let other = chats.create(&cwd, Provider::Claude)?;
        let mut width = "comfortable".to_owned();
        let mut chat = Chat::of(id);
        chat.add_to_composer("draft");
        let mut h = Harness::builder()
            .with_size(egui::vec2(810.0, 530.0))
            .build_ui_state(
                move |ui, chat: &mut Chat| chat.show(ui, &sessions, &cwd, &mut width, None),
                chat,
            );
        h.run_steps(2);
        assert_eq!(h.state().current, Some(id));
        assert_eq!(h.state().turns.len(), 25);
        h.get_by_label("Find in chat").click();
        h.run_steps(2);
        h.input_mut()
            .events
            .push(egui::Event::Text("needle".into()));
        selected(&mut h, "6/6");
        assert!(h.state().before.is_none());
        h.key_press(Key::Enter);
        selected(&mut h, "1/6");
        assert_eq!(h.state().turns.len(), 6);
        assert!(h.state().turns[0].prompt.lines().count() > 12);
        assert!(h.query_by_label("Show more").is_none());

        // This older page still shows a queued prompt that has already
        // disappeared from storage. Wrapping to the latest page must reload
        // the live turn and queue before deciding whether to send anything.
        h.state_mut()
            .queued
            .push(ruca_sessions::chat::queued::Queued {
                id: Uuid::new_v4(),
                image_attachments: vec![],
                plan: false,
                revision: 1,
                prompt: "already sent".into(),
            });
        h.state_mut().updated = Some(Instant::now());
        h.key_press_modifiers(Modifiers::SHIFT, Key::Enter);
        h.run_steps(1);
        assert!(h.state().before.is_none());
        assert!(
            h.state().pending.is_none(),
            "sent from a stale history page"
        );
        selected(&mut h, "6/6");
        assert!(h.state().queued.is_empty());
        assert!(!h.state().stalled);
        h.key_press(Key::Enter);
        selected(&mut h, "1/6");
        for n in 2..=5 {
            h.key_press(Key::Enter);
            selected(&mut h, &format!("{n}/6"));
        }
        assert_eq!(h.state().turns.len(), 25);
        h.key_press_modifiers(Modifiers::SHIFT, Key::Enter);
        selected(&mut h, "4/6");
        h.get_by_label("Previous match").click();
        selected(&mut h, "3/6");
        h.get_by_label("Next match").click();
        selected(&mut h, "4/6");

        // Refresh while an older page is open, without moving the selection.
        transcript(&chats, root.path(), 57)?;
        h.state_mut().updated = None;
        selected(&mut h, "4/7");
        h.key_press(Key::Escape);
        h.run_steps(3);
        assert!(!h.state().find.open);
        assert_eq!(h.state().composer(), "draft");
        h.get_by_label("Show more");
        h.get_by_label("Jump to latest").click();
        h.run_steps(3);
        assert!(h.state().before.is_none());

        // A reopened search is selected for replacement. Clearing or switching
        // conversations must not leave pending hits or a stale query.
        h.state_mut().open_find();
        h.run_steps(2);
        h.input_mut()
            .events
            .push(egui::Event::Text("missing".into()));
        let mut said = vec![];
        for _ in 0..500 {
            said.extend(crate::controls::spoken::tests::heard(&mut h, 1));
            if said.iter().any(|said| said == "No results") {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(said.last().unwrap(), "No results");
        assert_eq!(h.state().find.query, "missing");
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.run_steps(1);
        h.key_press(Key::Backspace);
        h.run_steps(2);
        assert!(h.state().find.query.is_empty());
        assert!(h.query_by_label("No results").is_none());
        // Both parts of each phrase must be marked in the actual rich reply.
        h.input_mut()
            .events
            .push(egui::Event::Text("hello world".into()));
        let first = selected(&mut h, "1/2");
        assert_eq!(first.len(), 2);
        h.key_press(Key::Enter);
        let second = selected(&mut h, "2/2");
        assert!(second.len() >= 2);
        assert_ne!(first, second);
        h.state_mut().open(other);
        h.run_steps(3);
        assert!(h.state().find.results.is_none());
        assert!(!h.state().find.open);
        Ok(())
    }
}
