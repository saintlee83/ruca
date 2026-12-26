//! Orca's cards for what an agent asks in a running turn: leave to use a tool, its questions, and
//! what its MCP servers ask for.
//! The oldest one waits over the composer; what became of the others stands under their turn.
use super::{
    Provider, Uuid, appearance, controls, documents, egui, files, hidden, notices, pictures,
    plan::Text,
};
use crate::{
    icons::{self, Icon},
    job::Job,
    picker, toast,
};
use egui::{Frame, Margin, RichText, ScrollArea, Sense, TextEdit, Ui, vec2};
use ruca_sessions::{
    Store,
    chat::asks::{Answer, Ask, Choice, Picked, Plan, Question, Tool, Wants, form::Page},
};
use std::{collections::HashMap, mem, path::PathBuf};

mod attached;
mod form;

/// A second click meant for the last card must not answer the next one, in seconds.
const SETTLE: f64 = 0.5;

#[derive(Default)]
pub(super) struct Asks {
    all: Vec<Ask>,
    card: Option<Card>,
    /// The answer on its way, and to what.
    work: Option<(Uuid, Job<bool>)>,
    /// The page to open once that answer counts.
    page: Option<String>,
    error: Option<String>,
    /// The answered plans unfolded under their turn.
    read: std::collections::HashSet<Uuid>,
    /// The card of an answer on its way, once its question waits no longer.
    over: Option<Card>,
    left: Left,
    /// Those of the other chats this window had open, with what was written for them.
    parked: HashMap<Uuid, Asks>,
}

/// What the user wrote and attached for a question that ended first.
#[derive(Default)]
struct Left {
    words: Vec<String>,
    files: attached::Files,
}

impl Left {
    fn is_empty(&self) -> bool {
        self.words.is_empty() && self.files.is_empty()
    }

    fn keep(&mut self, card: Card) {
        for draft in card.drafts {
            if draft.typed && !draft.other.trim().is_empty() {
                self.words.push(draft.other);
            }
            self.files.append(draft.files);
        }
    }
}

struct Card {
    item: Uuid,
    subagent: bool,
    shown: Shown,
    /// When it was first drawn.
    since: Option<f64>,
    instead: String,
    page: usize,
    drafts: Vec<Draft>,
}

/// Texts of the request with their hidden characters written out.
enum Shown {
    Tool(Tool),
    Questions(Vec<Question>),
    Plan(Plan),
    Form(form::Filling),
    Page(Page),
}

#[derive(Default)]
struct Draft {
    /// The choices as the agent wrote them.
    choices: Vec<String>,
    options: Vec<usize>,
    other: String,
    /// Whether `other` is part of the answer. A choice puts it aside without erasing it.
    typed: bool,
    files: attached::Files,
}

impl Draft {
    fn of(question: &Question) -> Self {
        Self {
            choices: question.options.iter().map(Choice::in_words).collect(),
            ..Self::default()
        }
    }

    /// The answer without its files, which come after `other`.
    fn picked(&self, question: &Question) -> Picked {
        // It takes one answer, so with files the pick is told in words.
        if !question.many
            && !self.files.is_empty()
            && let Some(&pick) = self.options.first()
        {
            return Picked {
                options: vec![],
                other: self.choices[pick].clone(),
            };
        }
        Picked {
            options: self.options.clone(),
            other: if self.typed {
                self.other.clone()
            } else {
                String::new()
            },
        }
    }

    fn answered(&self) -> bool {
        !self.options.is_empty()
            || (self.typed && !self.other.trim().is_empty())
            || !self.files.is_empty()
    }
}

fn shown(wants: &Wants) -> Shown {
    let clean = |text: &String| hidden::reveal(text);
    let some = |text: &Option<String>| text.as_ref().map(clean);
    match wants {
        Wants::Tool(tool) => Shown::Tool(Tool {
            title: some(&tool.title),
            name: clean(&tool.name),
            description: some(&tool.description),
            reason: some(&tool.reason),
            path: some(&tool.path),
            input: tool
                .input
                .iter()
                .map(|(key, value)| (clean(key), clean(value)))
                .collect(),
            turn: tool.turn.iter().map(clean).collect(),
            once: tool.once,
            words: tool.words,
        }),
        Wants::Questions(asked) => {
            let mut asked = asked.clone();
            for question in &mut asked {
                question.text = clean(&question.text);
                for option in &mut question.options {
                    option.label = clean(&option.label);
                    option.description = some(&option.description);
                    option.preview = some(&option.preview);
                }
            }
            Shown::Questions(asked)
        }
        Wants::Plan(plan) => Shown::Plan(Plan {
            text: clean(&plan.text),
            file: some(&plan.file),
        }),
        Wants::Form(asked) => Shown::Form(form::Filling::new(asked)),
        Wants::Page(page) => Shown::Page(form::clean(page)),
    }
}

impl Asks {
    pub fn switch(&mut self, old: Option<Uuid>, new: Option<Uuid>) {
        let mut parked = mem::take(&mut self.parked);
        let asks = mem::take(self);
        if let Some(old) = old
            && (asks.card.is_some() || asks.over.is_some() || !asks.left.is_empty())
        {
            parked.insert(old, asks);
        }
        *self = new.and_then(|new| parked.remove(&new)).unwrap_or_default();
        self.parked = parked;
        if let Some(card) = &mut self.card {
            card.since = None;
        }
    }

    /// Whether the rows under the turns changed. The card keeps what was typed in it.
    pub fn set(&mut self, all: Vec<Ask>) -> bool {
        if self.all == all {
            return false;
        }
        let first = all.iter().find(|ask| ask.waiting.is_some());
        if self.card.as_ref().map(|card| card.item) != first.map(|ask| ask.item) {
            self.error = None;
            if let Some(card) = self.card.take() {
                if self
                    .work
                    .as_ref()
                    .is_some_and(|(item, _)| *item == card.item)
                {
                    self.over = Some(card);
                } else {
                    self.left.keep(card);
                }
            }
            self.card = first.and_then(|ask| {
                let wants = ask.waiting.as_ref()?;
                let shown = shown(wants);
                let drafts = match wants {
                    Wants::Questions(asked) => asked.iter().map(Draft::of).collect(),
                    _ => vec![],
                };
                Some(Card {
                    item: ask.item,
                    subagent: ask.subagent,
                    shown,
                    since: None,
                    instead: String::new(),
                    page: 0,
                    drafts,
                })
            });
        }
        // Its server can say that the page is done while the card waits.
        if let Some(card) = &mut self.card
            && let Some(Wants::Page(page)) = first.and_then(|ask| ask.waiting.as_ref())
        {
            card.shown = Shown::Page(form::clean(page));
        }
        self.all = all;
        true
    }

    pub fn waiting(&self) -> bool {
        self.card.is_some()
    }

    /// The card that waits. True once an answer was sent and the chat is to be read again.
    pub fn card(
        &mut self,
        ui: &mut Ui,
        sessions: &Store,
        chat: Option<Uuid>,
        agent: Provider,
        text: &mut Text<'_>,
    ) -> bool {
        let mut sent = false;
        if let Some((item, job)) = &self.work
            && let Some(done) = job.poll()
        {
            let (item, counts) = (*item, matches!(done, Ok(true)));
            let page = self.page.take();
            if let (Ok(true), Some(page)) = (&done, page) {
                crate::browser::open_external(ui.ctx(), &page);
            }
            let over = self.over.take();
            // False: another window was first, or the turn ended. Its row says which.
            self.error = done.err().filter(|_| over.is_none()).map(|e| e.to_string());
            sent = self.error.is_none();
            // Until the chat is read again, nothing answers in its place.
            let card = self.card.take_if(|card| sent && card.item == item);
            if let Some(card) = over.or(card)
                && !counts
            {
                self.left.keep(card);
            }
            self.work = None;
        }
        let more = self.all.iter().filter(|ask| ask.waiting.is_some()).count();
        let (Some(card), Some(chat)) = (&mut self.card, chat) else {
            return sent;
        };
        let now = ui.input(|i| i.time);
        let age = now - *card.since.get_or_insert(now);
        if age < SETTLE {
            let rest = std::time::Duration::from_secs_f64(SETTLE - age);
            ui.ctx().request_repaint_after(rest);
        }
        let ready = age >= SETTLE && self.work.is_none();
        let sending = (self.work.as_ref()).is_some_and(|(item, _)| *item == card.item)
            && card.drafts.iter().any(|draft| !draft.files.is_empty());
        let p = appearance::palette(ui);
        let mut answer = None;
        let frame = Frame::new()
            .fill(p.card)
            .stroke((1.0, p.border))
            .corner_radius(8)
            .inner_margin(Margin::same(12));
        frame.show(ui, |ui| {
            ui.push_id(("ask", card.item), |ui| {
                ui.set_width(ui.available_width());
                // The composer's ink would hide a primary button's words.
                ui.visuals_mut().override_text_color = None;
                ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
                // Files take a while, and what is changed meanwhile would not go with them.
                let shown = ui.add_enabled_ui(!sending, |ui| match &mut card.shown {
                    Shown::Tool(tool) => {
                        about_tool(ui, tool, card.subagent);
                        tool_answer(ui, tool, agent, &mut card.instead, ready)
                    }
                    Shown::Plan(plan) => {
                        about_plan(ui, plan, card.item, card.subagent, text);
                        plan_answer(ui, &mut card.instead, ready)
                    }
                    Shown::Questions(asked) => {
                        let (page, drafts) = (&mut card.page, &mut card.drafts);
                        questions(ui, asked, page, drafts, (sessions, ready))
                    }
                    Shown::Form(form) => form.show(ui, card.subagent, ready),
                    Shown::Page(page) => form::page(ui, page, card.subagent, ready),
                });
                answer = shown.inner;
                if sending {
                    ui.weak("Sending your answer with its files…");
                }
                if more > 1 {
                    ui.weak(format!("{} more waiting", more - 1));
                }
                if let Some(e) = &self.error {
                    let said = format!("The answer was not sent. Try again. {e}");
                    ui.colored_label(p.destructive, said);
                }
            });
        });
        ui.add_space(8.0);
        if let Some(answer) = answer {
            let (sessions, item) = (sessions.clone(), card.item);
            self.error = None;
            self.page = match &card.shown {
                Shown::Page(page) if answer == Answer::Once && !page.completed => {
                    Some(page.url.clone())
                }
                _ => None,
            };
            let files: Vec<_> = card.drafts.iter().map(|d| d.files.copies()).collect();
            let job = Job::start(ui.ctx(), move || {
                let chats = sessions.chats()?;
                match answer {
                    Answer::Picked(picked) => {
                        attached::answer(&chats, (chat, item), picked, &files)
                    }
                    answer => chats.answer_ask(chat, item, &answer),
                }
            });
            self.work = Some((item, job));
        }
        sent
    }

    /// Files dropped on the chat go to the question that waits, as in Orca. False if it takes none.
    pub fn attach(&mut self, ctx: &egui::Context, sessions: &Store, paths: &[PathBuf]) -> bool {
        let card = self.card.as_mut().filter(|_| self.work.is_none());
        let Some(card) = card else { return false };
        let Shown::Questions(asked) = &card.shown else {
            return false;
        };
        let takes = asked[card.page].other;
        if takes {
            card.drafts[card.page]
                .files
                .add(ctx, sessions, paths.to_vec());
        } else {
            toast::info(
                ctx,
                "This question takes a choice only, so files cannot go with it.",
            );
        }
        takes
    }

    /// Shows what was written and attached for a question that ended before the answer counted, and
    /// gives it once the user wants it in the message, which has to take it now: `open`. Files the
    /// message has no `room` for stay here.
    pub fn left(
        &mut self,
        ui: &mut Ui,
        open: bool,
        room: usize,
    ) -> Option<(String, Vec<documents::Copy>, bool)> {
        if self.left.is_empty() {
            return None;
        }
        const ENDED: &str =
            "The question ended before your answer was sent. What is listed here was not used.";
        let Left { words, files } = &mut self.left;
        let mut add = false;
        let dismissed = notices::show(ui, Icon::Shield, false, ENDED, |ui| {
            for words in words.iter() {
                let words = RichText::new(words).size(12.0);
                ui.add(egui::Label::new(words).truncate());
            }
            files.show(ui, 96.0);
            let add_to = egui::Button::new("Add to message").small();
            add = ui.add_enabled(open && !files.loading(), add_to).clicked();
        });
        ui.add_space(8.0);
        if dismissed {
            self.left = Left::default();
        }
        add.then(|| {
            let words = mem::take(&mut self.left.words).join("\n\n");
            let files = self.left.files.take(room);
            (words, files, self.left.files.is_empty())
        })
    }

    /// What became of the turn's requests.
    pub fn after(
        &mut self,
        ui: &mut Ui,
        turn: u64,
        text: &mut Text<'_>,
        pictures: &mut pictures::Pictures,
        sessions: &Store,
        chat: Option<Uuid>,
    ) {
        for ask in &self.all {
            if ask.turn != turn || ask.waiting.is_some() {
                continue;
            }
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let ink = appearance::palette(ui).muted_foreground;
                let (mark, _) = ui.allocate_exact_size(vec2(14.0, 18.0), Sense::hover());
                let mark = egui::Rect::from_center_size(mark.center(), vec2(14.0, 14.0));
                icons::paint(ui.painter(), mark, Icon::Shield, ink);
                let said = hidden::strip(&ask.said, None, None).0;
                let font = appearance::activity_font(ui);
                ui.add(egui::Label::new(RichText::new(said).font(font).color(ink)).wrap());
            });
            ui.push_id(("files", ask.item), |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                // By their names. One that turns out to be none is a file like the others.
                let mut tiles = ask.pictures.clone();
                tiles.retain(|id| !pictures.no_picture(chat, *id));
                let others = ask.files.iter();
                files::rows(ui, others.filter(|file| !tiles.contains(&file.id)));
                pictures.saved_row(ui, sessions, chat, &tiles, "", None);
            });
            if let Some(plan) = &ask.plan {
                ui.push_id(ask.item, |ui| {
                    let open = self.read.contains(&ask.item);
                    let label = if open { "Hide plan" } else { "Show plan" };
                    if ui.link(label).clicked() && !self.read.remove(&ask.item) {
                        self.read.insert(ask.item);
                    }
                    if open {
                        text.show(ui, ask.item, &hidden::reveal(plan));
                    }
                });
            }
        }
    }
}

fn scroll(ui: &mut Ui, name: &str, most: f32, add: impl FnOnce(&mut Ui)) {
    ScrollArea::vertical()
        .id_salt(name)
        .max_height(most)
        .auto_shrink([false, true])
        .show(ui, add);
}

fn tall(ui: &Ui) -> f32 {
    (ui.ctx().screen_rect().height() * 0.35).min(288.0)
}

fn mono(text: &str) -> egui::Label {
    egui::Label::new(RichText::new(text).monospace().size(12.0))
        .wrap()
        .selectable(true)
}

fn about_tool(ui: &mut Ui, tool: &Tool, subagent: bool) {
    let most = tall(ui);
    scroll(ui, "request", most, |ui| {
        let title = format!("Allow {}?", tool.name);
        ui.label(RichText::new(tool.title.as_ref().unwrap_or(&title)).strong());
        if tool.title.is_some() {
            ui.weak(format!("Tool: {}", tool.name));
        }
        if subagent {
            ui.weak("Asked by a subagent");
        }
        if let Some(text) = &tool.description {
            ui.label(text);
        }
        if let Some(text) = &tool.reason {
            ui.label(format!("Reason: {text}"));
        }
        if let Some(path) = &tool.path
            && !tool.input.iter().any(|(_, value)| value == path)
        {
            ui.label(format!("Needs access to: {path}"));
        }
        for (key, value) in &tool.input {
            ui.weak(key);
            ui.add(mono(value));
        }
    });
}

fn tool_answer(
    ui: &mut Ui,
    tool: &Tool,
    agent: Provider,
    instead: &mut String,
    ready: bool,
) -> Option<Answer> {
    const TURN: &str = "Allow for the rest of this turn";
    if !tool.turn.is_empty() {
        scroll(ui, "covers", 72.0, |ui| {
            let covers = tool.turn.join(", ");
            ui.weak(if tool.once {
                format!("{TURN} covers this and {covers}. It is not saved to Claude's settings.")
            } else {
                format!("{TURN} covers {covers}, for everything the agent does in it.")
            });
        });
    }
    let turn = (!tool.turn.is_empty()).then_some(TURN);
    let hint = format!("Or tell {agent:?} what to do instead…");
    let instead = tool.words.then_some(instead);
    if !tool.once {
        let words = [TURN, "Deny", &hint, "Deny and send"];
        let answer = choice(ui, words, None, instead, ready)?;
        return Some(if answer == Answer::Once {
            Answer::Turn
        } else {
            answer
        });
    }
    let words = ["Allow", "Deny", &hint, "Deny and send"];
    choice(ui, words, turn, instead, ready)
}

fn about_plan(ui: &mut Ui, plan: &Plan, item: Uuid, subagent: bool, text: &mut Text<'_>) {
    ui.label(RichText::new("Review proposed plan").strong());
    if subagent {
        ui.weak("Asked by a subagent");
    }
    let most = tall(ui);
    scroll(ui, "plan", most, |ui| {
        text.show(ui, item, &plan.text);
        if let Some(file) = &plan.file {
            ui.add(egui::Label::new(RichText::new(format!("Plan file: {file}")).weak()).wrap());
        }
    });
}

fn plan_answer(ui: &mut Ui, change: &mut String, ready: bool) -> Option<Answer> {
    let hint = "Or tell Claude what to change…";
    let words = [
        "Approve plan",
        "Keep planning",
        hint,
        "Send and keep planning",
    ];
    choice(ui, words, None, Some(change), ready)
}

/// The buttons of a yes or no, in `words`: yes, no, the hint for what to say with a no, and the
/// button that sends it, which `instead` has room for. `turn` is the button that also allows more.
fn choice(
    ui: &mut Ui,
    [yes, no, hint, send]: [&str; 4],
    turn: Option<&str>,
    instead: Option<&mut String>,
    ready: bool,
) -> Option<Answer> {
    let mut answer = None;
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        if controls::primary_button(ui, ready, yes).clicked() {
            answer = Some(Answer::Once);
        }
        if let Some(turn) = turn
            && ui.add_enabled(ready, egui::Button::new(turn)).clicked()
        {
            answer = Some(Answer::Turn);
        }
        if ui.add_enabled(ready, egui::Button::new(no)).clicked() {
            answer = Some(Answer::Deny(None));
        }
    });
    let Some(instead) = instead else {
        return answer;
    };
    ui.horizontal(|ui| {
        let room = (ui.available_width() - 180.0).max(80.0);
        let field = TextEdit::singleline(instead)
            .hint_text(hint)
            .desired_width(room);
        named(ui.add(field), hint);
        let said = ready && !instead.trim().is_empty();
        let button = egui::Button::new(send);
        if ui.add_enabled(said, button).clicked() {
            answer = Some(Answer::Deny(Some(instead.trim().to_owned())));
        }
    });
    answer
}

fn named(field: egui::Response, name: &str) -> egui::Response {
    field.ctx.accesskit_node_builder(field.id, |node| {
        node.set_label(name);
    });
    field
}

fn questions(
    ui: &mut Ui,
    asked: &[Question],
    page: &mut usize,
    drafts: &mut [Draft],
    (sessions, ready): (&Store, bool),
) -> Option<Answer> {
    let (question, draft) = (&asked[*page], &mut drafts[*page]);
    let most = tall(ui);
    scroll(ui, &format!("question {page}"), most, |ui| {
        if asked.len() > 1 {
            ui.weak(format!("Question {} of {}", *page + 1, asked.len()));
        }
        ui.label(RichText::new(&question.text).strong());
        for (index, option) in question.options.iter().enumerate() {
            let mut on = draft.options.contains(&index);
            if question.many {
                if ui.checkbox(&mut on, &option.label).clicked() {
                    draft.options.retain(|&other| other != index);
                    if on {
                        draft.options.push(index);
                    }
                }
            } else if ui.radio(on, &option.label).clicked() {
                (draft.options, draft.typed) = (vec![index], false);
            }
            ui.indent(index, |ui| {
                if let Some(about) = &option.description {
                    ui.weak(about);
                }
                if let Some(preview) = option.preview.as_ref().filter(|_| !question.many) {
                    ui.add(mono(preview));
                }
            });
        }
    });
    const TYPED: &str = "Type your answer";
    // Its own for each question, as a pasted picture goes to that one alone.
    let field = ui.id().with(("answer", *page));
    let typed = |ui: &mut Ui| {
        if !question.many
            && !question.options.is_empty()
            && ui.radio(draft.typed, "Other").clicked()
        {
            draft.typed = true;
            draft.options.clear();
        }
        let edit = TextEdit::singleline(&mut draft.other)
            .id(field)
            .hint_text(TYPED)
            .desired_width((ui.available_width() - 28.0).max(40.0));
        if named(ui.add(edit), TYPED).changed() {
            draft.typed = true;
            if !question.many {
                draft.options.clear();
            }
        }
        let clip = Icon::named("Paperclip");
        let clip = ui.add_enabled_ui(ready, |ui| {
            controls::small_icon_button(ui, clip, "Attach files to this answer")
        });
        if let Some(paths) = picker::files(&clip.inner, field) {
            draft.files.add(ui.ctx(), sessions, paths);
        }
    };
    if question.other {
        ui.horizontal(typed);
        draft.files.paste(ui, field, field);
        if draft.files.show(ui, 96.0) {
            ui.memory_mut(|m| m.request_focus(field));
        }
    }
    ui.add_space(4.0);
    let answered = draft.answered();
    let (mut answer, mut waits) = (None, None);
    ui.horizontal_wrapped(|ui| {
        if *page > 0 && ui.button("Back").clicked() {
            *page -= 1;
        } else if *page + 1 < asked.len() {
            if ui.button(if answered { "Next" } else { "Skip" }).clicked() {
                *page += 1;
            }
        } else {
            let any = drafts.iter().any(Draft::answered);
            // Those of the questions before are not shown now.
            drafts.iter_mut().for_each(|draft| draft.files.poll());
            waits = drafts.iter().position(|draft| !draft.files.ready());
            if controls::primary_button(ui, ready && any && waits.is_none(), "Submit").clicked() {
                let picked = drafts.iter().zip(asked).map(|(draft, q)| draft.picked(q));
                answer = Some(Answer::Picked(picked.collect()));
            }
        }
        if ui
            .add_enabled(ready, egui::Button::new("Dismiss"))
            .clicked()
        {
            answer = Some(Answer::Dismiss);
        }
    });
    if let Some(at) = waits {
        if at != *page {
            ui.weak(format!("Question {} has a file that is not ready.", at + 1));
        } else if !drafts[at].files.loading() {
            ui.weak("Remove the file that cannot be attached.");
        }
    }
    answer
}

#[cfg(test)]
mod tests;
