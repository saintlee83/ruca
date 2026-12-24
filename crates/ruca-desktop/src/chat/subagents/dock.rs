//! Orca's chip over the transcript's end while workers of the chat's runs, subagents or background
//! commands run or have failed, opened to one row for each: the workers first, the commands under a
//! heading of their own, then the tasks that run in other chats. A row leads to where it stands
//! among the steps, or to its chat. A failed one stays until it is cleared.
use super::{
    super::{
        Turn, Uuid,
        bot_cards::{self, Target},
        controls, egui,
        steps::Step,
        theme, timing,
    },
    Folds, Key, Place, State, Stop, ending, note, refused, stop_button,
};
use crate::{icons::Icon, job::Job};
use egui::{Align2, FontId, Rect, RectAlign, RichText, Ui, vec2};
use ruca_sessions::{
    Store,
    chat::subagents::dock::{Call, Dock, Handed},
};
use std::{collections::HashSet, io};

/// The chip's height and its gap to the transcript's end.
const HEIGHT: f32 = 24.0;
const GAP: f32 = 8.0;

/// In the order they are listed.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Worker,
    Subagent,
    Command,
    Elsewhere,
}

enum Lead {
    Step(Key),
    Chat(Target),
}

pub(in crate::chat) struct Row {
    lead: Lead,
    kind: Kind,
    name: String,
    /// How long it has run, or why it failed.
    beside: Option<String>,
    stop: Option<(String, Stop)>,
    failed: Option<Call>,
}

/// What is read beside the turns, off the UI thread, and what was cleared.
#[derive(Default)]
pub(super) struct Beside {
    read: Option<(Uuid, Job<Dock>)>,
    shown: Option<(Uuid, Dock)>,
    /// Hidden from the press on, whatever a read that began before it says.
    cleared: HashSet<Call>,
    clearing: Vec<(Vec<Call>, Job<()>)>,
}

impl Folds {
    /// Takes in what was read for the chat and, when its turns are `fresh`, reads it again.
    pub(in crate::chat) fn refresh(
        &mut self,
        ctx: &egui::Context,
        sessions: &Store,
        chat: Option<Uuid>,
        fresh: bool,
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
        if fresh && beside.read.is_none() {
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
                    name: name.clone(),
                    beside: timing::clock(step, true, now),
                    stop: folds.stoppable(turn.session, step),
                    failed: None,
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
            name: failure.name.clone(),
            beside: Some(failure.reason.clone()),
            stop: None,
            failed: Some(failure.call.clone()),
        }));
        let took = |task: &Handed| timing::took(now.saturating_sub(task.since_ms), false);
        let workers = dock.workers.iter().filter(|worker| {
            let failed = worker.failed.as_ref();
            failed.is_none_or(|(call, _)| !folds.beside.cleared.contains(call))
        });
        found.extend(workers.map(|worker| {
            let (name, lead) = task(&worker.task);
            Row {
                lead,
                kind: Kind::Worker,
                name,
                beside: match &worker.failed {
                    Some((_, why)) => Some(bot_cards::line(why)),
                    None if worker.queued => Some("Starting…".to_owned()),
                    None => took(&worker.task),
                },
                stop: None,
                failed: worker.failed.as_ref().map(|(call, _)| call.clone()),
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

/// Orca's Stop all atop the list, which asks for no confirmation, and Clear failed for several.
fn head(ui: &mut Ui, rows: &[Row], pressed: &mut Vec<String>, clear: &mut Vec<Call>) {
    let stops = || rows.iter().filter_map(|run| run.stop.as_ref());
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
    let (mut asked, mut pressed, mut clear) = (None, vec![], vec![]);
    egui::Area::new(ui.id().with("subagent-dock"))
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
                        let (led, stopped) = match (&run.stop, &run.failed) {
                            (Some((_, stop)), _) => {
                                stop_button(ui, &run.name, stop, 26.0, |ui| line(ui, &run))
                            }
                            (_, Some(call)) => {
                                let label = format!("Clear {}", run.name);
                                let button = |ui: &mut Ui| {
                                    controls::small_icon_button_tip(
                                        ui,
                                        Icon::Close,
                                        &label,
                                        "Clear",
                                    )
                                };
                                let (led, cleared) = ending(ui, 26.0, |ui| line(ui, &run), button);
                                clear.extend(cleared.then(|| call.clone()));
                                (led, false)
                            }
                            _ => (line(ui, &run), false),
                        };
                        if let Some((call, stop)) = &run.stop {
                            refused(ui, stop);
                            pressed.extend(stopped.then(|| call.clone()));
                        }
                        if led {
                            asked = Some(run.lead);
                            ui.close();
                        }
                    }
                });
            });
        });
    folds.pressed.extend(pressed);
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
