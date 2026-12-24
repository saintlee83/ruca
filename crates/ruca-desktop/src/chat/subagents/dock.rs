//! Orca's chip over the transcript's end while subagents or background commands run, opened to one
//! row for each, the commands under a heading of their own. A row leads to where it stands among
//! the steps.
use super::{
    super::{Turn, controls, egui, steps::Step, theme, timing},
    Folds, Key, Place, State, Stop, note, refused, stop_button,
};
use egui::{Align2, FontId, Rect, RectAlign, RichText, Ui, vec2};

/// The chip's height and its gap to the transcript's end.
const HEIGHT: f32 = 24.0;
const GAP: f32 = 8.0;

pub(in crate::chat) struct Running {
    key: Key,
    name: String,
    clock: Option<String>,
    stop: Option<(String, Stop)>,
    command: bool,
}

/// The subagents that run now, those inside others too, then the background commands.
pub(in crate::chat) fn running(turns: &[Turn], folds: &Folds) -> Vec<Running> {
    fn visit(
        (turn, folds): (&Turn, &Folds),
        steps: &[Step],
        place: &mut Place,
        now: u64,
        found: &mut Vec<Running>,
    ) {
        for (index, step) in steps.iter().enumerate() {
            let (name, state) = match (&step.agent, &step.background) {
                (Some(agent), _) => (&agent.name, agent.state),
                (_, Some(command)) => (&step.target, command.state),
                _ => continue,
            };
            place.push(index);
            if state == State::Working {
                found.push(Running {
                    key: (turn.number, place.clone()),
                    name: name.clone(),
                    clock: timing::clock(step, true, now),
                    stop: folds.stoppable(turn.session, step),
                    command: step.agent.is_none(),
                });
            }
            if let Some(agent) = &step.agent {
                visit((turn, folds), &agent.steps, place, now, found);
            }
            place.pop();
        }
    }
    let mut found = vec![];
    for turn in turns.iter().filter(|turn| turn.state == "running") {
        let now = timing::now_ms();
        visit((turn, folds), &turn.steps, &mut vec![], now, &mut found);
    }
    found.sort_by_key(|run| run.command);
    found
}

/// The chip's words, and those a screen reader says: Orca tells the commands apart.
fn count(running: &[Running]) -> (String, String) {
    let plural = |count, one: &str| match count {
        1 => format!("1 {one}"),
        count => format!("{count} {one}s"),
    };
    let commands = running.iter().filter(|run| run.command).count();
    let agents = plural(running.len() - commands, "subagent");
    let background = plural(commands, "background command");
    if commands == 0 {
        (
            format!("{} running", running.len()),
            format!("{agents} running"),
        )
    } else if commands == running.len() {
        (background.clone(), format!("{background} running"))
    } else {
        (
            format!("{agents} · {}", plural(commands, "command")),
            format!("{agents}, {background} running"),
        )
    }
}

/// What the transcript keeps free at its end for the chip.
pub(in crate::chat) fn room(running: &[Running]) -> f32 {
    if running.is_empty() {
        0.0
    } else {
        HEIGHT + GAP
    }
}

impl Folds {
    /// Whether this frame scrolls to a row rather than follow the transcript's end.
    pub(in crate::chat) fn leading(&self) -> bool {
        self.reveal.is_some()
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

fn line(ui: &mut Ui, run: &Running) -> bool {
    let p = theme::palette(ui.ctx());
    let fill = controls::RowFill {
        hover: p.wash(0.06),
        current: p.wash(0.06),
    };
    let stopping = matches!(run.stop, Some((_, Stop::Asked)));
    let clock = run.clock.as_deref().filter(|_| !stopping);
    let clock = clock.unwrap_or(if stopping { "Stopping…" } else { "" });
    let label = format!("Go to {}", run.name);
    let (rect, response) = controls::row(ui, 26.0, false, true, fill, &label);
    let font = FontId::proportional(13.0);
    let clock = controls::truncated(ui, clock, font, p.muted_foreground, 80.0);
    let room = rect.width() - clock.size().x - 36.0;
    let font = if run.command {
        FontId::monospace(12.0)
    } else {
        FontId::proportional(13.0)
    };
    let name = controls::truncated(ui, &run.name, font, p.foreground, room);
    let painter = ui.painter();
    painter.circle_filled(rect.left_center() + vec2(12.0, 0.0), 3.0, p.primary);
    for (galley, x) in [
        (name, rect.left() + 22.0),
        (clock.clone(), rect.right() - 8.0 - clock.size().x),
    ] {
        let at = egui::pos2(x, rect.center().y - galley.size().y / 2.0);
        painter.galley(at, galley, p.foreground);
    }
    response.on_hover_text(&run.name).clicked()
}

/// Orca's Stop all atop the list, which asks for no confirmation.
fn stop_all(ui: &mut Ui, running: &[Running], pressed: &mut Vec<String>) {
    let stops = || running.iter().filter_map(|run| run.stop.as_ref());
    if stops().next().is_none() {
        return;
    }
    let left = stops().filter(|(_, stop)| !matches!(stop, Stop::Asked));
    let left: Vec<_> = left.map(|(call, _)| call.clone()).collect();
    let label = if left.is_empty() {
        "Stopping…"
    } else {
        "Stop all"
    };
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if controls::ghost_button(ui, !left.is_empty(), label).clicked() {
                pressed.extend(left);
            }
        });
    });
    ui.separator();
}

/// Draws the chip inside `viewport`, the transcript's, so that it never covers the composer.
pub(in crate::chat) fn show(ui: &Ui, running: Vec<Running>, viewport: Rect, folds: &mut Folds) {
    folds.reveal = None;
    if running.is_empty() || viewport.height() < 2.0 * (HEIGHT + GAP) {
        return;
    }
    let p = theme::palette(ui.ctx());
    let (mut asked, mut pressed) = (None, vec![]);
    egui::Area::new(ui.id().with("subagent-dock"))
        .pivot(Align2::CENTER_BOTTOM)
        .fixed_pos(viewport.center_bottom() - vec2(0.0, GAP))
        .movable(false)
        .show(ui.ctx(), |ui| {
            let (words, label) = count(&running);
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
            ui.painter().circle_filled(dot, 3.0, p.primary);
            let menu = egui::Popup::menu(&chip).align(RectAlign::TOP).gap(GAP);
            let menu = menu.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
            menu.show(|ui| {
                ui.set_width(300.0);
                stop_all(ui, &running, &mut pressed);
                // Without the least height the open list would not grow with its rows.
                let rows = egui::ScrollArea::vertical()
                    .max_height(240.0)
                    .min_scrolled_height(240.0);
                rows.show(ui, |ui| {
                    // The bar of a long list would lie over the buttons.
                    ui.set_max_width(ui.available_width() - 10.0);
                    let first = running.iter().position(|run| run.command);
                    for (index, run) in running.into_iter().enumerate() {
                        if index > 0 && first == Some(index) {
                            ui.separator();
                            note(ui, "Background commands");
                        }
                        let (led, stopped) = match &run.stop {
                            Some((_, stop)) => {
                                stop_button(ui, &run.name, stop, 26.0, |ui| line(ui, &run))
                            }
                            None => (line(ui, &run), false),
                        };
                        if let Some((call, stop)) = &run.stop {
                            refused(ui, stop);
                            pressed.extend(stopped.then(|| call.clone()));
                        }
                        if led {
                            asked = Some(run.key);
                            ui.close();
                        }
                    }
                });
            });
        });
    folds.pressed.extend(pressed);
    if let Some(key) = asked {
        folds.lead(key);
        ui.ctx().request_repaint();
    }
}
