//! A turn's steps, and Orca's row for each subagent among them, several under one that sums them
//! up. The row unfolds in place to what Orca's sheet holds: the prompt, the steps, with a
//! subagent's own ones under it, and the result.
use super::{
    FileAction, Turn, appearance,
    bot_cards::Target,
    controls, decided,
    edit_cards::{EditCards, Place, flip, landed},
    egui, find, hidden, listed, message,
    outputs::Outputs,
    pictures::{Pictures, Scope},
    step_line,
    steps::{self, Step, tokens},
    steps_whole, timing,
};
use crate::icons::{self, Icon};
use egui::{Frame, Margin, RichText, Sense, Ui, vec2};
use ruca_sessions::{
    Store, Uuid,
    chat::subagents::{State, Stops, Subagent, Text, dock::Call},
};
use std::{collections::HashSet, io, ops::Range, path::Path};

pub(super) mod dock;
mod runs;

/// The lines and characters of a prompt shown before Show more.
const PROMPT_LINES: usize = 3;
const PROMPT_CHARS: usize = 300;

type Key = (u64, Place);

#[derive(Default)]
pub(super) struct Folds {
    /// The rows that sum up several, by where those stand, and the open runs of tools.
    groups: HashSet<Key>,
    open: HashSet<Key>,
    /// The row the next frame scrolls to.
    reveal: Option<Key>,
    prompts: HashSet<Key>,
    /// The running turn, if what it runs beside itself can be stopped.
    pub stops: Option<Stops>,
    /// The steps whose Stop was pressed.
    pressed: Vec<String>,
    /// The workers whose Stop was pressed, with their names.
    halted: Vec<(Call, String)>,
    beside: dock::Beside,
    /// The failures whose Clear was pressed.
    clear: Vec<Call>,
    /// The chat a row of the dock leads to.
    pub chat: Option<Target>,
}

/// What the Stop of a running subagent or background command does.
#[derive(Clone)]
enum Stop {
    Offered,
    Asked,
    /// It can be pressed again, after what went wrong.
    Refused(String),
}

impl Folds {
    /// The step's id and its Stop, if what it started can be stopped.
    fn stoppable(&self, session: Uuid, step: &Step) -> Option<(String, Stop)> {
        let stops = self.stops.as_ref().filter(|s| s.session == session)?;
        step.task()?;
        let id = step.id.clone()?;
        let stop = match stops.asked.get(&id) {
            None => Stop::Offered,
            Some(None) => Stop::Asked,
            Some(Some(why)) => Stop::Refused(why.clone()),
        };
        Some((id, stop))
    }

    /// Asks the agent for the stops that were pressed.
    pub(super) fn stop(&mut self, sessions: &Store, chat: Uuid) -> io::Result<()> {
        let pressed = std::mem::take(&mut self.pressed);
        if let Some(stops) = self.stops.as_mut().filter(|_| !pressed.is_empty()) {
            let chats = sessions.chats()?;
            for id in pressed {
                // False when it ended meanwhile or another window asked, which the next read shows.
                chats.stop_subagent(chat, stops.session, &id)?;
                stops.asked.insert(id, None);
            }
        }
        Ok(())
    }
}

/// Draws a row with a Stop at its end, and tells whether that was pressed.
fn stop_button<R>(
    ui: &mut Ui,
    name: &str,
    stop: &Stop,
    height: f32,
    row: impl FnOnce(&mut Ui) -> R,
) -> (R, bool) {
    ending(ui, height, row, |ui| {
        let ready = !matches!(stop, Stop::Asked);
        let button = ui.add_enabled_ui(ready, |ui| {
            let label = format!("Stop {name}");
            controls::small_icon_button_tip(ui, Icon::Square, &label, "Stop")
        });
        button.inner.on_disabled_hover_text("Stopping…")
    })
}

/// Draws a row with a small button at its end, and tells whether that was pressed.
fn ending<R>(
    ui: &mut Ui,
    height: f32,
    row: impl FnOnce(&mut Ui) -> R,
    button: impl FnOnce(&mut Ui) -> egui::Response,
) -> (R, bool) {
    ui.horizontal(|ui| {
        let room = ui.available_width() - 20.0 - ui.spacing().item_spacing.x;
        let shown = ui.allocate_ui(vec2(room, height), row).inner;
        (shown, button(ui).clicked())
    })
    .inner
}

fn refused(ui: &mut Ui, stop: &Stop) {
    if let Stop::Refused(why) = stop {
        let ink = appearance::palette(ui).destructive;
        ui.label(RichText::new(why).size(12.0).color(ink));
    }
}

/// Draws the steps of one turn.
pub(super) struct Steps<'a> {
    pub turn: &'a Turn,
    pub cwd: &'a Path,
    pub leading: f32,
    pub previews: bool,
    pub folds: &'a mut Folds,
    pub cards: &'a mut EditCards,
    pub outputs: &'a mut Outputs,
    pub sessions: &'a Store,
    pub markdown: &'a mut egui_commonmark::CommonMarkCache,
    pub action: &'a mut Option<FileAction>,
    pub pictures: &'a mut Pictures,
    pub assets: Option<Scope<'a>>,
    pub find: &'a mut find::Find,
    /// The part of the notices among them in Find, and the first of the steps.
    pub notices: (usize, usize),
}

fn status(state: State) -> &'static str {
    match state {
        State::Working => "Working",
        State::Completed => "Completed",
        State::Failed => "Failed",
        State::Stopped => "Stopped",
        State::Unknown => "Status unavailable",
    }
}

/// `general-purpose` reads as `General purpose`.
fn role(role: &str) -> String {
    let words = role.replace(['-', '_'], " ");
    let mut chars = words.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// What stands beside a subagent's name: its type, how it stands and for how long, its tool calls
/// and the tokens it used.
fn facts(agent: &Subagent, clock: Option<String>, stopping: bool) -> String {
    let calls = agent.calls.map(|count| match count {
        1 => "1 tool call".to_owned(),
        count => format!("{count} tool calls"),
    });
    [
        Some(role(&agent.role)).filter(|role| !role.is_empty() && agent.role != agent.name),
        Some(
            if stopping {
                "Stopping…"
            } else {
                status(agent.state)
            }
            .to_owned(),
        ),
        clock,
        calls,
        agent
            .tokens
            .map(|count| format!("{} tokens", tokens(count))),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ")
}

fn note(ui: &mut Ui, text: &str) {
    let ink = appearance::palette(ui).muted_foreground;
    ui.label(RichText::new(text).size(12.0).color(ink));
}

/// Orca's words for several subagents: how many, how they stand, for how long together and the
/// tokens they used.
fn summary(steps: &[Step], live: bool, now_ms: u64) -> (String, String, State) {
    let agents = || steps.iter().filter_map(|step| step.agent.as_ref());
    let count = |state| agents().filter(|agent| agent.state == state).count();
    let told = |state| match (state, count(state)) {
        (State::Completed, _) => "completed".to_owned(),
        (State::Working, count) => format!("{count} working"),
        (State::Failed, count) => format!("{count} failed"),
        (State::Stopped, count) => format!("{count} stopped"),
        (State::Unknown, count) => format!("{count} with status unavailable"),
    };
    // One that failed is told before the others end.
    let worst = [State::Failed, State::Stopped, State::Unknown];
    let worst = worst.into_iter().find(|state| count(*state) > 0);
    let working = count(State::Working) > 0;
    let (ran, state, verdict) = match worst {
        Some(worst) if working => {
            let verdict = format!("{} +{}", told(State::Working), told(worst));
            ("Kicked off", State::Working, verdict)
        }
        None if working => ("Kicked off", State::Working, told(State::Working)),
        worst => {
            let state = worst.unwrap_or(State::Completed);
            ("Ran", state, told(state))
        }
    };
    let used: u64 = agents().filter_map(|agent| agent.tokens).sum();
    let facts = [
        Some(verdict),
        together(steps, live, now_ms).and_then(|ms| timing::took(ms, !working)),
        (used > 0).then(|| format!("{} tokens", tokens(used))),
    ];
    (
        format!("{ran} {} subagents", agents().count()),
        facts.into_iter().flatten().collect::<Vec<_>>().join(" · "),
        state,
    )
}

/// How long at least one of the subagents worked, unless one ended nobody knows when.
fn together(steps: &[Step], live: bool, now_ms: u64) -> Option<u64> {
    let mut runs = vec![];
    for step in steps {
        let Some(agent) = &step.agent else {
            continue;
        };
        let now = (live && agent.state == State::Working).then_some(now_ms);
        let end = step.ended_ms.or(now)?;
        runs.extend(step.started_ms.map(|start| (start, end)));
    }
    runs.sort_unstable();
    let (mut covered, mut reach) = (None, 0);
    for (start, end) in runs {
        *covered.get_or_insert(0) += end.saturating_sub(start.max(reach));
        reach = reach.max(end);
    }
    covered
}

/// The row that unfolds a subagent, or several, or a run of tools.
fn row(
    ui: &mut Ui,
    icon: Icon,
    name: &str,
    facts: &str,
    state: State,
    open: bool,
) -> egui::Response {
    let p = appearance::palette(ui);
    let font = appearance::activity_font(ui);
    let small = egui::FontId::new(12.0, font.family.clone());
    let width = ui.available_width();
    // The name gives way first, but never to less than a third of the row.
    let beside = controls::truncated(ui, facts, small, p.muted_foreground, width * 0.6);
    let room = (width - beside.size().x - 60.0).max(width * 0.3);
    let title = controls::truncated(ui, name, font, p.foreground, room);
    let (rect, response) = ui.allocate_exact_size(vec2(width, 24.0), Sense::click());
    let label = match facts {
        "" => name.to_owned(),
        facts => format!("{name}, {facts}"),
    };
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::CollapsingHeader, true, open, &label)
    });
    let painter = ui.painter();
    if response.hovered() || response.has_focus() {
        painter.rect_filled(rect, 4, p.wash(0.06));
    }
    let middle = rect.center().y;
    let square = |x: f32, size: f32| {
        egui::Rect::from_center_size(egui::pos2(rect.left() + x, middle), vec2(size, size))
    };
    let ink = if state == State::Failed {
        p.destructive
    } else {
        p.muted_foreground
    };
    icons::paint(painter, square(7.0, 13.0), icon, ink);
    if state == State::Working {
        painter.circle_filled(square(13.0, 0.0).center() + vec2(0.0, 5.0), 3.0, p.primary);
    }
    let mut x = rect.left() + 20.0;
    for (galley, ink) in [(title, p.foreground), (beside, ink)] {
        let size = galley.size();
        painter.galley_with_override_text_color(egui::pos2(x, middle - size.y / 2.0), galley, ink);
        x += size.x + 8.0;
    }
    let chevron = if open {
        Icon::ChevronDown
    } else {
        Icon::ChevronRight
    };
    let mark = square(x - rect.left() + 6.0, 13.0);
    icons::paint(painter, mark, chevron, p.muted_foreground);
    response.on_hover_text(name)
}

impl Steps<'_> {
    /// Draws the steps at `place`: the turn's own, or those of the subagent that stands there.
    /// They are `live` while what they stand in still works.
    pub(super) fn show(&mut self, ui: &mut Ui, steps: &[Step], place: &mut Place, live: bool) {
        self.part(ui, steps, 0..steps.len(), place, live);
    }

    /// The same for some of the steps.
    pub(super) fn part(
        &mut self,
        ui: &mut Ui,
        steps: &[Step],
        shown: Range<usize>,
        place: &mut Place,
        live: bool,
    ) {
        // Several stand together where the first does, as in Orca.
        let first = steps.iter().position(|step| step.agent.is_some());
        let several = steps.iter().filter(|step| step.agent.is_some()).count() > 1;
        for index in shown {
            let step = &steps[index];
            if several && step.agent.is_some() {
                if first == Some(index) {
                    let key = (self.turn.number, place.clone());
                    self.group(ui, steps, 0..steps.len(), key, place, live);
                }
            } else if listed(step, self.turn) && timing::listed(step, live) {
                self.step(ui, index, step, place, live);
            }
        }
    }

    /// The subagents among the steps `shown`, whose fold is `key`.
    fn group(
        &mut self,
        ui: &mut Ui,
        steps: &[Step],
        shown: Range<usize>,
        key: Key,
        place: &mut Place,
        live: bool,
    ) {
        ui.push_id(("subagents", self.turn.number, shown.start), |ui| {
            let (name, facts, state) = summary(&steps[shown.clone()], live, timing::now_ms());
            let open = self.folds.groups.contains(&key);
            if row(ui, Icon::Bot, &name, &facts, state, open).clicked() {
                flip(&mut self.folds.groups, key);
            }
            if open {
                ui.indent("subagents", |ui| {
                    for index in shown {
                        if steps[index].agent.is_some() {
                            self.step(ui, index, &steps[index], place, live);
                        }
                    }
                });
            }
        });
    }

    fn step(&mut self, ui: &mut Ui, index: usize, step: &Step, place: &mut Place, live: bool) {
        place.push(index);
        ui.push_id((self.turn.number, index), |ui| {
            if let Some(agent) = &step.agent {
                let live = live && agent.state == State::Working;
                let clock = timing::clock(step, live, timing::now_ms());
                let stop = self.folds.stoppable(self.turn.session, step);
                self.agent(ui, agent, (clock, stop), place, live);
            } else if let Some(edit) = landed(step) {
                let card = ((self.turn.number, place.clone()), false);
                if let Some(open) = self.cards.card(ui, card, edit, self.cwd) {
                    *self.action = Some(open);
                }
            } else if step.notice.is_some() {
                if place.len() == 1 {
                    let (part, first) = self.notices;
                    let earlier = &self.turn.steps[first..index];
                    let turn = self.turn.number;
                    self.find.notice(ui, turn, part, earlier, step);
                } else {
                    decided::row(ui, step);
                }
            } else if step.action == steps::MESSAGE {
                self.words(ui, step.detail.as_deref().unwrap_or(""), place);
            } else {
                let mut told = steps_whole::Row::default();
                let line = ui.scope(|ui| step_line(ui, step, live, self.cwd, &mut told));
                let line = line.response;
                if told.asked.is_some() {
                    *self.action = told.asked;
                }
                // The dock leads to a background command.
                let key = (self.turn.number, place.clone());
                if self.folds.reveal.as_ref() == Some(&key) {
                    line.scroll_to_me(Some(egui::Align::Min));
                }
                let at = (self.turn.session, &*place);
                let short = told.short.then_some(self.cwd);
                self.outputs.show(ui, self.sessions, at, step, live, short);
            }
            let inside = place.len() > 1;
            self.pictures
                .of_step(ui, self.assets, self.turn.session, step, inside);
            if let Some(why) = &step.withheld {
                note(ui, why);
            }
        });
        place.pop();
    }

    /// What a subagent wrote, drawn as a reply is.
    fn words(&mut self, ui: &mut Ui, text: &str, place: &Place) {
        let id = (self.turn.session, place);
        let p = appearance::palette(ui);
        let message = message::Message::new(id, self.leading, p, self.cwd, self.previews);
        message.show(ui, self.markdown, text);
        if let Some(action) = message.file() {
            *self.action = Some(action);
        }
    }

    fn agent(
        &mut self,
        ui: &mut Ui,
        agent: &Subagent,
        (clock, stop): (Option<String>, Option<(String, Stop)>),
        place: &mut Place,
        live: bool,
    ) {
        let key = (self.turn.number, place.clone());
        let open = self.folds.open.contains(&key);
        let stopping = matches!(stop, Some((_, Stop::Asked)));
        let facts = facts(agent, clock, stopping);
        let name = hidden::reveal(&agent.name);
        let row = |ui: &mut Ui| row(ui, Icon::Bot, &name, &facts, agent.state, open);
        let row = if let Some((id, stop)) = stop {
            let (row, pressed) = stop_button(ui, &name, &stop, 24.0, row);
            refused(ui, &stop);
            if pressed {
                self.folds.pressed.push(id);
            }
            row
        } else {
            row(ui)
        };
        if row.clicked() {
            flip(&mut self.folds.open, key.clone());
        }
        if self.folds.reveal.as_ref() == Some(&key) {
            row.scroll_to_me(Some(egui::Align::Min));
        }
        if !open {
            return;
        }
        ui.indent("subagent", |ui| {
            if !agent.prompt.text.is_empty() {
                self.prompt(ui, &agent.prompt, key);
            }
            self.show(ui, &agent.steps, place, live);
            if agent.omitted {
                note(ui, "Later steps are not shown.");
            }
            if agent.steps.is_empty() {
                if agent.calls.is_none() {
                    note(ui, "The agent does not report what its subagents do.");
                } else if agent.state == State::Working {
                    note(ui, "No steps yet");
                }
            }
            self.answer(ui, agent, place);
        });
    }

    fn prompt(&mut self, ui: &mut Ui, prompt: &Text, key: Key) {
        let p = appearance::palette(ui);
        let lines = prompt.text.split_inclusive('\n').take(PROMPT_LINES);
        let short: String = lines.flat_map(str::chars).take(PROMPT_CHARS).collect();
        let whole = self.folds.prompts.contains(&key);
        Frame::new()
            .fill(p.wash(if p.dark { 0.07 } else { 0.04 }))
            .corner_radius(8)
            .inner_margin(Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                note(ui, "Prompt");
                let long = short.len() < prompt.text.len();
                let shown = if long && !whole {
                    format!("{}…", short.trim_end())
                } else {
                    prompt.text.clone()
                };
                ui.label(RichText::new(shown).size(13.0).color(p.foreground));
                if prompt.cut && (whole || !long) {
                    note(ui, "The rest of the prompt was not kept.");
                }
                if long {
                    let label = if whole { "Show less" } else { "Show more" };
                    if ui.link(label).clicked() {
                        flip(&mut self.folds.prompts, key);
                    }
                }
            });
    }

    fn answer(&mut self, ui: &mut Ui, agent: &Subagent, place: &Place) {
        let p = appearance::palette(ui);
        let failed = agent.state == State::Failed;
        if agent.answer.text.is_empty() {
            match agent.state {
                State::Working => {}
                State::Stopped => note(ui, "Stopped before replying"),
                _ => note(ui, "Ended without a reply"),
            }
            return;
        }
        let (title, ink) = if failed {
            ("Failed", p.destructive)
        } else {
            ("Result", p.muted_foreground)
        };
        ui.label(RichText::new(title).size(12.0).color(ink));
        self.words(ui, &agent.answer.text, place);
        if agent.answer.cut {
            note(ui, "The rest of the result was not kept.");
        }
    }
}

#[cfg(test)]
mod tests;
