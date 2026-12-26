//! Orca's chip over the transcript's end while workers of the chat's runs, subagents or background
//! commands run or have failed, opened to one row for each: the workers first, the commands under a
//! heading of their own, then the tasks that run in other chats. A row leads to where it stands
//! among the steps, or to its chat. A failed one stays until it is cleared. A worker is
//! stopped from its row alone, never with the rest.
use super::{
    super::{
        Turn, Uuid,
        bot_cards::{self, Target},
        controls, egui, hidden,
        steps::Step,
        theme, timing,
    },
    Folds, Key, Place, State, Stop, ending, note, refused, stop_button,
};
use crate::{icons::Icon, job::Job, toast};
use egui::{Align2, FontId, Rect, RectAlign, RichText, Ui, UiBuilder, vec2};
use ruca_sessions::{
    Store,
    chat::subagents::dock::{Call, Dock, Handed},
};
use std::{
    collections::{HashMap, HashSet},
    hash::Hash,
    io,
};

/// The chip's height and its gap to the transcript's end.
const HEIGHT: f32 = 24.0;
const GAP: f32 = 8.0;
/// The notice that a worker was over before its Stop.
pub(super) const OVER: &str = "worker-over";

/// In the order they are listed.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Kind {
    Worker,
    Subagent,
    Command,
    Elsewhere,
}

#[derive(Hash)]
enum Lead {
    Step(Key),
    Chat(Target),
}

/// What a Stop ends: what a step of the running turn started, or a run's worker.
enum Ends {
    Step(String),
    Worker(Call),
}

pub(in crate::chat) struct Row {
    lead: Lead,
    kind: Kind,
    name: String,
    /// How long it has run, or why it failed.
    beside: Option<String>,
    stop: Option<(Ends, Stop)>,
    failed: Option<Call>,
    /// All that a failed worker said, to copy.
    error: Option<String>,
}

/// What is read beside the turns, off the UI thread, and what was cleared.
#[derive(Default)]
pub(super) struct Beside {
    read: Option<(Uuid, Job<Dock>)>,
    shown: Option<(Uuid, Dock)>,
    /// To be read once the read that runs is over.
    due: bool,
    /// Hidden from the press on, whatever a read that began before it says.
    cleared: HashSet<Call>,
    clearing: Vec<(Vec<Call>, Job<()>)>,
    stopping: Vec<(Call, String, Job<bool>)>,
    /// Workers whose Stop has ended. A read that began before it still lists them.
    over: HashSet<Call>,
    refused: HashMap<Call, String>,
}

impl Folds {
    /// Takes in what was read for the chat. A `look` at the store reads it again when the chat was
    /// read too, or when a row is listed: its worker can die, and a failure gets old.
    pub(in crate::chat) fn refresh(
        &mut self,
        ctx: &egui::Context,
        sessions: &Store,
        chat: Option<Uuid>,
        look: Option<bool>,
    ) {
        let beside = &mut self.beside;
        beside.read.take_if(|(of, _)| Some(*of) != chat);
        beside.shown.take_if(|(of, _)| Some(*of) != chat);
        let Some(chat) = chat else { return };
        if let Some(done) = beside.read.as_ref().and_then(|(_, job)| job.poll()) {
            beside.read = None;
            // Old rows would say more than is known.
            beside.shown = done.ok().map(|dock| (chat, dock));
        }
        let quiet = |(_, dock): &(Uuid, Dock)| *dock == Dock::default();
        beside.due |= look.is_some_and(|read| {
            read || beside.read.is_none() && !beside.shown.as_ref().is_some_and(quiet)
        });
        if beside.due && beside.read.is_none() {
            beside.due = false;
            let sessions = sessions.clone();
            let job = Job::start(ctx, move || sessions.chats()?.dock(chat));
            beside.read = Some((chat, job));
        }
    }

    /// Clears the failures that were pressed. An error is why some are listed again.
    pub(in crate::chat) fn clear(
        &mut self,
        ctx: &egui::Context,
        sessions: &Store,
        chat: Uuid,
    ) -> io::Result<()> {
        let calls = std::mem::take(&mut self.clear);
        let beside = &mut self.beside;
        if !calls.is_empty() {
            beside.cleared.extend(calls.iter().cloned());
            let (sessions, asked) = (sessions.clone(), calls.clone());
            let job = Job::start(ctx, move || sessions.chats()?.clear_failures(chat, &asked));
            beside.clearing.push((calls, job));
        }
        let mut outcome = Ok(());
        beside.clearing.retain(|(calls, job)| match job.poll() {
            None => true,
            Some(done) => {
                if let Err(error) = done {
                    beside.cleared.retain(|call| !calls.contains(call));
                    let why = format!("The failed rows could not be cleared. Try again. {error}");
                    outcome = Err(io::Error::new(error.kind(), why));
                }
                false
            }
        });
        outcome
    }

    /// Stops the workers that were pressed, and takes in how that went.
    pub(in crate::chat) fn stop_workers(
        &mut self,
        ctx: &egui::Context,
        sessions: &Store,
        chat: Uuid,
    ) {
        let beside = &mut self.beside;
        for (call, name) in self.halted.drain(..) {
            beside.refused.remove(&call);
            let (sessions, asked) = (sessions.clone(), call.clone());
            let job = Job::start(ctx, move || sessions.chats()?.stop_run_worker(chat, &asked));
            beside.stopping.push((call, name, job));
        }
        beside.stopping.retain(|(call, name, job)| {
            let Some(done) = job.poll() else {
                return true;
            };
            match done {
                Ok(stopped) => {
                    beside.over.insert(call.clone());
                    if !stopped {
                        let text = format!("{name} had already ended");
                        let card = toast::Card::default();
                        toast::card(ctx, OVER, text, "", None, card, toast::STAYS);
                    }
                }
                Err(error) => {
                    let why = format!("It could not be stopped. Try again. {error}");
                    beside.refused.insert(call.clone(), why);
                }
            }
            false
        });
    }
}

impl Beside {
    #[cfg(test)]
    pub(super) fn reading(&self) -> bool {
        self.read.is_some()
    }

    fn stop(&self, call: &Call) -> Stop {
        if self.stopping.iter().any(|(asked, ..)| asked == call) {
            Stop::Asked
        } else if let Some(why) = self.refused.get(call) {
            Stop::Refused(why.clone())
        } else {
            Stop::Offered
        }
    }
}

/// Its bot and what it works on, and the way to its chat.
fn task(task: &Handed) -> (String, Lead) {
    let saved = bot_cards::line(&task.saved);
    let name = format!("{} · {saved}", bot_cards::line(&task.name));
    let lead = Lead::Chat(Target::Chat {
        bot: task.bot,
        chat: task.chat,
        title: saved,
    });
    (name, lead)
}

/// The workers of the chat's runs and the subagents that run now, those inside others too, with
/// those that failed lately, then the background commands and what runs in other chats.
pub(in crate::chat) fn rows(turns: &[Turn], folds: &Folds) -> Vec<Row> {
    fn visit(
        (turn, folds): (&Turn, &Folds),
        steps: &[Step],
        place: &mut Place,
        now: u64,
        found: &mut Vec<Row>,
    ) {
        for (index, step) in steps.iter().enumerate() {
            let (name, state) = match (&step.agent, &step.background) {
                (Some(agent), _) => (&agent.name, agent.state),
                (_, Some(command)) => (&step.target, command.state),
                _ => continue,
            };
            place.push(index);
            if state == State::Working {
                found.push(Row {
                    lead: Lead::Step((turn.number, place.clone())),
                    kind: match step.agent {
                        Some(_) => Kind::Subagent,
                        None => Kind::Command,
                    },
                    name: hidden::reveal(name),
                    beside: timing::clock(step, true, now),
                    stop: (folds.stoppable(turn.session, step))
                        .map(|(call, stop)| (Ends::Step(call), stop)),
                    failed: None,
                    error: None,
                });
            }
            if let Some(agent) = &step.agent {
                visit((turn, folds), &agent.steps, place, now, found);
            }
            place.pop();
        }
    }
    let mut found = vec![];
    let now = timing::now_ms();
    if let Some((_, dock)) = &folds.beside.shown {
        let failed = dock.failed.iter();
        let failed = failed.filter(|failure| !folds.beside.cleared.contains(&failure.call));
        found.extend(failed.map(|failure| Row {
            lead: Lead::Step((failure.turn, failure.place.clone())),
            kind: if failure.background {
                Kind::Command
            } else {
                Kind::Subagent
            },
            name: hidden::reveal(&failure.name),
            beside: Some(failure.reason.clone()),
            stop: None,
            failed: Some(failure.call.clone()),
            error: None,
        }));
        let took = |task: &Handed| timing::took(now.saturating_sub(task.since_ms), false);
        let workers = dock.workers.iter().filter(|worker| {
            let gone = match worker.failed {
                Some(_) => &folds.beside.cleared,
                None => &folds.beside.over,
            };
            !gone.contains(&worker.call)
        });
        found.extend(workers.map(|worker| {
            let (name, lead) = task(&worker.task);
            Row {
                lead,
                kind: Kind::Worker,
                name,
                beside: match &worker.failed {
                    Some(why) => Some(bot_cards::line(why.lines().next().unwrap_or(""))),
                    None if worker.queued => Some("Starting…".to_owned()),
                    None => took(&worker.task),
                },
                stop: (worker.failed.is_none()).then(|| {
                    let call = worker.call.clone();
                    (Ends::Worker(call), folds.beside.stop(&worker.call))
                }),
                failed: worker.failed.as_ref().map(|_| worker.call.clone()),
                error: worker.failed.clone(),
            }
        }));
        found.extend(dock.handed.iter().map(|handed| {
            let (name, lead) = task(handed);
            Row {
                lead,
                kind: Kind::Elsewhere,
                name,
                beside: took(handed),
                stop: None,
                failed: None,
                error: None,
            }
        }));
    }
    for turn in turns.iter().filter(|turn| turn.state == "running") {
        visit((turn, folds), &turn.steps, &mut vec![], now, &mut found);
    }
    found.sort_by_key(|row| row.kind);
    found
}

/// The chip's words, and those a screen reader says: Orca tells the commands apart.
fn count(rows: &[Row]) -> (String, String) {
    let failed = rows.iter().filter(|row| row.failed.is_some()).count();
    let of = |kind| {
        let running = rows.iter().filter(|row| row.failed.is_none());
        running.filter(|row| row.kind == kind).count()
    };
    let (workers, agents) = (of(Kind::Worker), of(Kind::Subagent));
    let (commands, elsewhere) = (of(Kind::Command), of(Kind::Elsewhere));
    let own = workers + agents + commands;
    let (mut words, mut said) = (vec![], vec![]);
    if failed > 0 {
        words.push(format!("{failed} failed"));
        said.push(format!("{failed} failed"));
    }
    if own > 0 {
        let (counted, spoken) = running(workers, agents, commands);
        words.push(counted);
        said.push(spoken);
    }
    if elsewhere > 0 {
        words.push(if own > 0 {
            format!("+{elsewhere}")
        } else {
            format!("{elsewhere} running")
        });
        let tasks = if elsewhere == 1 { "task" } else { "tasks" };
        said.push(format!("{elsewhere} {tasks} running in other chats"));
    }
    (words.join(" · "), said.join(", "))
}

/// Orca counts one kind of agent as what runs, and names the kinds when there are several.
fn running(workers: usize, agents: usize, commands: usize) -> (String, String) {
    let plural = |count, one: &str| match count {
        1 => format!("1 {one}"),
        count => format!("{count} {one}s"),
    };
    let kinds = [(workers, "worker"), (agents, "subagent")];
    let named = kinds.into_iter().filter(|(count, _)| *count > 0);
    let mut words: Vec<_> = named.map(|(count, one)| plural(count, one)).collect();
    let mut said = words.clone();
    if commands > 0 {
        let background = plural(commands, "background command");
        words.push(if words.is_empty() {
            background.clone()
        } else {
            plural(commands, "command")
        });
        said.push(background);
    } else if words.len() == 1 {
        words = vec![format!("{} running", workers + agents)];
    }
    (words.join(" · "), format!("{} running", said.join(", ")))
}

/// What the transcript keeps free at its end for the chip.
pub(in crate::chat) fn room(rows: &[Row]) -> f32 {
    if rows.is_empty() { 0.0 } else { HEIGHT + GAP }
}

impl Folds {
    /// Whether this frame scrolls to a row rather than follow the transcript's end.
    pub(in crate::chat) fn leading(&self) -> bool {
        self.reveal.is_some()
    }

    /// The turn of that row.
    pub(in crate::chat) fn leads_to(&self) -> Option<u64> {
        self.reveal.as_ref().map(|(turn, _)| *turn)
    }

    /// Unfolds a row and all it stands in, and scrolls to it.
    fn lead(&mut self, (turn, place): Key) {
        for depth in 0..place.len() {
            self.groups.insert((turn, place[..depth].to_vec()));
            self.open.insert((turn, place[..=depth].to_vec()));
        }
        self.reveal = Some((turn, place));
    }
}

/// Draws a row whose buttons are named by `key` rather than by their place, as a child's are: when
/// the list changes, a held press or the focus would pass to the row that takes its place.
fn keyed<R>(ui: &mut Ui, key: impl Hash, row: impl FnOnce(&mut Ui) -> R) -> R {
    let mut builder = UiBuilder::new()
        .layer_id(ui.layer_id())
        .max_rect(ui.available_rect_before_wrap())
        .style(ui.style().clone());
    if ui.is_sizing_pass() {
        builder = builder.sizing_pass().invisible();
    }
    let mut child = Ui::new(ui.ctx().clone(), ui.id().with(key), builder);
    child.set_clip_rect(ui.clip_rect());
    child.set_opacity(ui.opacity());
    let drawn = row(&mut child);
    ui.advance_cursor_after_rect(child.min_rect());
    drawn
}

fn line(ui: &mut Ui, run: &Row) -> bool {
    let p = theme::palette(ui.ctx());
    let fill = controls::RowFill {
        hover: p.wash(0.06),
        current: p.wash(0.06),
    };
    let stopping = matches!(run.stop, Some((_, Stop::Asked)));
    let beside = run.beside.as_deref().filter(|_| !stopping);
    let beside = beside.unwrap_or(if stopping { "Stopping…" } else { "" });
    let label = match (&run.lead, &run.failed) {
        (Lead::Chat(_), Some(_)) => format!("Open the chat of {}, failed: {beside}", run.name),
        (Lead::Chat(_), _) if stopping => format!("Open the chat of {}, stopping", run.name),
        (Lead::Chat(_), _) => format!("Open the chat of {}, running", run.name),
        (_, Some(_)) => format!("Go to {}, failed: {beside}", run.name),
        _ => format!("Go to {}", run.name),
    };
    // Without bots there is no way to their chats.
    let open = matches!(run.lead, Lead::Step(_)) || crate::bots::enabled(ui.ctx());
    let (rect, response) = controls::row(ui, 26.0, false, open, fill, &label);
    let font = FontId::proportional(13.0);
    let (ink, most) = match run.failed {
        Some(_) => (p.destructive, rect.width() * 0.45),
        None => (p.muted_foreground, 80.0),
    };
    let clock = controls::truncated(ui, beside, font, ink, most);
    let room = rect.width() - clock.size().x - 36.0;
    let font = if run.kind == Kind::Command {
        FontId::monospace(12.0)
    } else {
        FontId::proportional(13.0)
    };
    let name = controls::truncated(ui, &run.name, font, p.foreground, room);
    let painter = ui.painter();
    let dot = if run.failed.is_some() {
        p.destructive
    } else {
        p.primary
    };
    painter.circle_filled(rect.left_center() + vec2(12.0, 0.0), 3.0, dot);
    for (galley, x) in [
        (name, rect.left() + 22.0),
        (clock.clone(), rect.right() - 8.0 - clock.size().x),
    ] {
        let at = egui::pos2(x, rect.center().y - galley.size().y / 2.0);
        painter.galley(at, galley, p.foreground);
    }
    let hover = match &run.failed {
        Some(_) => format!("{}\n{beside}", run.name),
        None => run.name.clone(),
    };
    response.on_hover_text(hover).clicked()
}

/// The row of a failure, with a button for all that a worker said.
fn copyable(ui: &mut Ui, run: &Row) -> bool {
    let Some(error) = &run.error else {
        return line(ui, run);
    };
    let row = |ui: &mut Ui| line(ui, run);
    let (led, copied) = ending(ui, 26.0, row, |ui| {
        let label = format!("Copy the error of {}", run.name);
        controls::small_icon_button_tip(ui, Icon::Copy, &label, "Copy error")
    });
    if copied {
        toast::copy(ui.ctx(), error, "error");
    }
    led
}

/// Orca's Stop all atop the list, which asks for no confirmation, and Clear failed for several.
fn head(ui: &mut Ui, rows: &[Row], pressed: &mut Vec<String>, clear: &mut Vec<Call>) {
    let stops = || {
        rows.iter().filter_map(|run| match &run.stop {
            Some((Ends::Step(call), stop)) => Some((call, stop)),
            _ => None,
        })
    };
    let failed = || rows.iter().filter_map(|run| run.failed.as_ref());
    let (stoppable, several) = (stops().next().is_some(), failed().count() > 1);
    if !stoppable && !several {
        return;
    }
    let left = stops().filter(|(_, stop)| !matches!(stop, Stop::Asked));
    let left: Vec<_> = left.map(|(call, _)| call.clone()).collect();
    let label = if left.is_empty() {
        "Stopping…"
    } else if rows.iter().any(|run| run.kind == Kind::Worker) {
        // It leaves the workers alone.
        "Stop subagents and commands"
    } else {
        "Stop all"
    };
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if stoppable && controls::ghost_button(ui, !left.is_empty(), label).clicked() {
                pressed.extend(left);
            }
            if several && controls::ghost_button(ui, true, "Clear failed").clicked() {
                clear.extend(failed().cloned());
            }
        });
    });
    ui.separator();
}

/// Draws the chip inside `viewport`, the transcript's, so that it never covers the composer.
pub(in crate::chat) fn show(ui: &Ui, rows: Vec<Row>, viewport: Rect, folds: &mut Folds) {
    folds.reveal = None;
    if rows.is_empty() || viewport.height() < 2.0 * (HEIGHT + GAP) {
        return;
    }
    let p = theme::palette(ui.ctx());
    let (mut asked, mut pressed, mut halted, mut clear) = (None, vec![], vec![], vec![]);
    let size = |id| egui::AreaState::load(ui.ctx(), id).and_then(|area| area.size);
    let dock = ui.id().with("subagent-dock");
    let chip = size(dock);
    egui::Area::new(dock)
        .pivot(Align2::CENTER_BOTTOM)
        .fixed_pos(viewport.center_bottom() - vec2(0.0, GAP))
        .movable(false)
        .show(ui.ctx(), |ui| {
            let (words, label) = count(&rows);
            let text = RichText::new(format!("    {words}")).size(12.0);
            let chip = egui::Button::new(text.color(p.foreground))
                .fill(p.card)
                .stroke((1.0, p.border))
                .corner_radius(12)
                .min_size(vec2(0.0, HEIGHT))
                .wrap_mode(egui::TextWrapMode::Extend);
            let chip = ui.add(chip);
            chip.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label.as_str())
            });
            let dot = chip.rect.left_center() + vec2(12.0, 0.0);
            let ink = if rows.iter().any(|row| row.failed.is_some()) {
                p.destructive
            } else {
                p.primary
            };
            ui.painter().circle_filled(dot, 3.0, ink);
            let menu = egui::Popup::menu(&chip).align(RectAlign::TOP).gap(GAP);
            let menu = menu.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
            let id = menu.get_id();
            let before = size(id);
            menu.show(|ui| {
                ui.set_width(300.0);
                head(ui, &rows, &mut pressed, &mut clear);
                // Without the least height the open list would not grow with its rows.
                let list = egui::ScrollArea::vertical()
                    .max_height(240.0)
                    .min_scrolled_height(240.0);
                list.show(ui, |ui| {
                    // The bar of a long list would lie over the buttons.
                    ui.set_max_width(ui.available_width() - 10.0);
                    let mut last = None;
                    for run in rows {
                        let above = last.replace(run.kind);
                        let heading = match run.kind {
                            Kind::Worker | Kind::Subagent => None,
                            Kind::Command => Some("Background commands"),
                            Kind::Elsewhere => Some("Other chats"),
                        };
                        if let Some(heading) = heading.filter(|_| above != Some(run.kind))
                            && (above.is_some() || run.kind == Kind::Elsewhere)
                        {
                            if above.is_some() {
                                ui.separator();
                            }
                            note(ui, heading);
                        }
                        let key = (&run.lead, run.kind, run.failed.is_some());
                        let led = keyed(ui, key, |ui| match (&run.stop, &run.failed) {
                            (Some((ends, stop)), _) => {
                                let row = |ui: &mut Ui| line(ui, &run);
                                let (led, stopped) = stop_button(ui, &run.name, stop, 26.0, row);
                                refused(ui, stop);
                                match ends {
                                    _ if !stopped => {}
                                    Ends::Step(call) => pressed.push(call.clone()),
                                    Ends::Worker(call) => {
                                        halted.push((call.clone(), run.name.clone()));
                                    }
                                }
                                led
                            }
                            (_, Some(call)) => {
                                let row = |ui: &mut Ui| copyable(ui, &run);
                                let (led, cleared) = ending(ui, 26.0, row, |ui| {
                                    let label = format!("Clear {}", run.name);
                                    let icon = Icon::Close;
                                    controls::small_icon_button_tip(ui, icon, &label, "Clear")
                                });
                                clear.extend(cleared.then(|| call.clone()));
                                led
                            }
                            _ => line(ui, &run),
                        });
                        if led {
                            asked = Some(run.lead);
                            ui.close();
                        }
                    }
                });
            });
            // The list is placed by the height it had, so a press would meet another row.
            if before.is_some() && before != size(id) {
                ui.ctx()
                    .request_discard("a row came to the dock or left it");
            }
        });
    // So is the chip, and a new one by no size at all.
    if chip != size(dock) {
        ui.ctx().request_discard("the dock's chip got another size");
    }
    folds.pressed.extend(pressed);
    folds.halted.extend(halted);
    folds.clear.extend(clear);
    match asked {
        Some(Lead::Step(key)) => {
            folds.lead(key);
            ui.ctx().request_repaint();
        }
        Some(Lead::Chat(chat)) => folds.chat = Some(chat),
        None => {}
    }
}
