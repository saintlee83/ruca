//! Orca's chip over the transcript's end while subagents run, opened to one row for each. A row
//! leads to where that subagent stands among the steps.
use super::{
    super::{Turn, controls, egui, steps::Step, theme, timing},
    Folds, Key, Place, State, Stop, refused, stop_button,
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
}

/// The subagents that run now, those inside others too.
pub(in crate::chat) fn running(turns: &[Turn], folds: &Folds) -> Vec<Running> {
    fn visit(
        (turn, folds): (&Turn, &Folds),
        steps: &[Step],
        place: &mut Place,
        now: u64,
        found: &mut Vec<Running>,
    ) {
        for (index, step) in steps.iter().enumerate() {
            let Some(agent) = &step.agent else {
                continue;
            };
            place.push(index);
            if agent.state == State::Working {
                found.push(Running {
                    key: (turn.number, place.clone()),
                    name: agent.name.clone(),
                    clock: timing::clock(step, true, now),
                    stop: folds.stoppable(turn.session, step),
                });
            }
            visit((turn, folds), &agent.steps, place, now, found);
            place.pop();
        }
    }
    let mut found = vec![];
    for turn in turns.iter().filter(|turn| turn.state == "running") {
        let now = timing::now_ms();
        visit((turn, folds), &turn.steps, &mut vec![], now, &mut found);
    }
    found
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
    /// Whether this frame scrolls to a subagent rather than follow the transcript's end.
    pub(in crate::chat) fn leading(&self) -> bool {
        self.reveal.is_some()
    }

    /// Unfolds a subagent's row and all it stands in, and scrolls to it.
    fn lead(&mut self, (turn, place): Key) {
        for depth in 0..place.len() {
            self.groups.insert((turn, place[..depth].to_vec()));
            self.open.insert((turn, place[..=depth].to_vec()));
        }
        self.reveal = Some((turn, place));
    }
}

fn line(ui: &mut Ui, agent: &Running) -> bool {
    let p = theme::palette(ui.ctx());
    let fill = controls::RowFill {
        hover: p.wash(0.06),
        current: p.wash(0.06),
    };
    let stopping = matches!(agent.stop, Some((_, Stop::Asked)));
    let clock = agent.clock.as_deref().filter(|_| !stopping);
    let clock = clock.unwrap_or(if stopping { "Stopping…" } else { "" });
    let label = format!("Go to {}", agent.name);
    let (rect, response) = controls::row(ui, 26.0, false, true, fill, &label);
    let font = FontId::proportional(13.0);
    let clock = controls::truncated(ui, clock, font.clone(), p.muted_foreground, 80.0);
    let room = rect.width() - clock.size().x - 36.0;
    let name = controls::truncated(ui, &agent.name, font, p.foreground, room);
    let painter = ui.painter();
    painter.circle_filled(rect.left_center() + vec2(12.0, 0.0), 3.0, p.primary);
    for (galley, x) in [
        (name, rect.left() + 22.0),
        (clock.clone(), rect.right() - 8.0 - clock.size().x),
    ] {
        let at = egui::pos2(x, rect.center().y - galley.size().y / 2.0);
        painter.galley(at, galley, p.foreground);
    }
    response.on_hover_text(&agent.name).clicked()
}

/// Draws the chip inside `viewport`, the transcript's, so that it never covers the composer.
pub(in crate::chat) fn show(ui: &Ui, running: Vec<Running>, viewport: Rect, folds: &mut Folds) {
    folds.reveal = None;
    if running.is_empty() || viewport.height() < 2.0 * (HEIGHT + GAP) {
        return;
    }
    let p = theme::palette(ui.ctx());
    let (mut asked, mut pressed) = (None, None);
    egui::Area::new(ui.id().with("subagent-dock"))
        .pivot(Align2::CENTER_BOTTOM)
        .fixed_pos(viewport.center_bottom() - vec2(0.0, GAP))
        .movable(false)
        .show(ui.ctx(), |ui| {
            let text = RichText::new(format!("    {} running", running.len())).size(12.0);
            let chip = egui::Button::new(text.color(p.foreground))
                .fill(p.card)
                .stroke((1.0, p.border))
                .corner_radius(12)
                .min_size(vec2(0.0, HEIGHT));
            let chip = ui.add(chip);
            let plural = if running.len() == 1 { "" } else { "s" };
            let label = format!("{} subagent{plural} running", running.len());
            chip.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label.as_str())
            });
            let dot = chip.rect.left_center() + vec2(12.0, 0.0);
            ui.painter().circle_filled(dot, 3.0, p.primary);
            let menu = egui::Popup::menu(&chip).align(RectAlign::TOP).gap(GAP);
            let menu = menu.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
            menu.show(|ui| {
                ui.set_width(300.0);
                // Without the least height the open list would not grow with its rows.
                let rows = egui::ScrollArea::vertical()
                    .max_height(240.0)
                    .min_scrolled_height(240.0);
                rows.show(ui, |ui| {
                    // The bar of a long list would lie over the buttons.
                    ui.set_max_width(ui.available_width() - 10.0);
                    for agent in running {
                        let (led, stopped) = match &agent.stop {
                            Some((_, stop)) => {
                                stop_button(ui, &agent.name, stop, 26.0, |ui| line(ui, &agent))
                            }
                            None => (line(ui, &agent), false),
                        };
                        if let Some((call, stop)) = &agent.stop {
                            refused(ui, stop);
                            pressed = pressed.take().or(stopped.then(|| call.clone()));
                        }
                        if led {
                            asked = Some(agent.key);
                            ui.close();
                        }
                    }
                });
            });
        });
    folds.pressed = folds.pressed.take().or(pressed);
    if let Some(key) = asked {
        folds.lead(key);
        ui.ctx().request_repaint();
    }
}
