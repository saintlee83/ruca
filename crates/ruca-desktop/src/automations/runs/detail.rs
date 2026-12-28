//! Only read the selected run's own turn. A chat can have other replies,
//! and its current automation may now use a different prompt or bot.
use super::{Ask, BotTarget, Key, Refresh, Row, Run, Status, controls, destination, stamp, theme};
use crate::job::Job;
use eframe::egui::{self, RichText, Ui};
use ruca_sessions::{
    Store,
    chat::{Provider, Turn, schedule::RunSetup},
};
use std::io;

const CHUNK: usize = 16 * 1024;

struct Content {
    provider: Provider,
    turn: Option<Turn>,
    precheck: Option<String>,
    setup: Option<RunSetup>,
}

fn printed(ui: &mut Ui, title: &str, output: &str) {
    ui.add_space(10.);
    ui.label(RichText::new(title).strong());
    ui.add(
        egui::Label::new(RichText::new(output).text_style(super::output()))
            .wrap()
            .selectable(true),
    );
}

pub(super) struct Detail {
    key: Key,
    from_automation: bool,
    observed: Option<(Option<u64>, String)>,
    pending: Option<Job<Content>>,
    content: Option<io::Result<Content>>,
    limit: usize,
}

impl Detail {
    pub(super) fn new(key: Key, from_automation: bool) -> Self {
        Self {
            key,
            from_automation,
            observed: None,
            pending: None,
            content: None,
            limit: CHUNK,
        }
    }

    fn load(&mut self, ui: &Ui, sessions: &Store, run: &Run, refresh: Refresh) {
        let current = (run.turn, run.state.clone());
        let reload = self.observed.as_ref() != Some(&current) || refresh == Refresh::Manual;
        // Streaming text can change within one turn, and a setup script starts and ends before
        // it. Keep the previous text visible while the next history sample loads, with one job at a time.
        let streaming = refresh == Refresh::History
            && Status::of(run) == Status::Running
            && self.pending.is_none();
        if reload || streaming {
            if reload {
                self.content = None;
            }
            self.observed = Some(current);
            let (store, key, id, number, folder) = (
                sessions.clone(),
                run.id,
                run.chat,
                run.turn,
                run.workspace.clone(),
            );
            self.pending = Some(Job::start(ui.ctx(), move || {
                let chats = store.chats()?;
                let record = chats.info(id)?;
                if record.cwd != folder {
                    return Err(io::Error::other(
                        "This chat belongs to a different workspace.",
                    ));
                }
                let turn = number
                    .map(|n| {
                        chats
                            .history(id, n.checked_add(1), 1)?
                            .pop()
                            .filter(|t| t.number == n)
                            .ok_or_else(|| io::Error::other("This run’s turn is unavailable."))
                    })
                    .transpose()?;
                Ok(Content {
                    provider: record.provider,
                    precheck: if turn.is_none() {
                        chats.precheck_output(key)?
                    } else {
                        None
                    },
                    setup: chats.run_setup_of(key)?,
                    turn,
                })
            }));
        }
        if let Some(result) = self.pending.as_ref().and_then(Job::poll) {
            self.content = Some(result);
            self.pending = None;
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        rows: &[Row],
        bots: &[BotTarget],
        sessions: &Store,
        refresh: Refresh,
    ) -> (bool, Option<Ask>) {
        let p = theme::palette(ui.ctx());
        let Some(row) = rows.iter().find(|r| r.schedule.id == self.key.schedule) else {
            ui.weak("The automation is no longer available.");
            return (ui.button("Back to runs").clicked(), None);
        };
        let back = if self.from_automation {
            "Back to automation"
        } else {
            "Back to runs"
        };
        let index = row.runs.iter().position(|run| run.id == self.key.run);
        let mut step = None;
        let mut leave = false;
        ui.horizontal_wrapped(|ui| {
            leave = ui.button(back).clicked();
            let newer = index.and_then(|i| i.checked_sub(1));
            let older = index.and_then(|i| row.runs.get(i + 1).map(|_| i + 1));
            if ui
                .add_enabled(newer.is_some(), egui::Button::new("Newer run"))
                .clicked()
            {
                step = newer;
            }
            if ui
                .add_enabled(older.is_some(), egui::Button::new("Older run"))
                .clicked()
            {
                step = older;
            }
        });
        if leave {
            return (
                true,
                self.from_automation
                    .then_some(Ask::Automation(row.schedule.id)),
            );
        }
        let Some(index) = index else {
            ui.weak("This run is no longer in recent history.");
            return (false, None);
        };
        let run = &row.runs[step.unwrap_or(index)];
        if step.is_some() {
            *self = Self::new(Key::of(row, run), self.from_automation);
        }
        self.load(ui, sessions, run, refresh);
        let mut action = None;
        ui.add_space(12.);
        ui.add(egui::Label::new(RichText::new(&row.schedule.name).size(17.).strong()).truncate())
            .on_hover_text(&row.schedule.name);
        ui.horizontal_wrapped(|ui| {
            let state = Status::of(run);
            ui.colored_label(state.ink(&p), state.label());
            let open = match (run.in_terminal, run.session) {
                (true, Some(_)) => Some("Open Terminal"),
                (false, _) if !state.skipped() => Some("Open in Chat"),
                _ => None,
            };
            if open.is_some_and(|label| controls::primary_button(ui, true, label).clicked()) {
                let place = run.workspace.clone();
                action = Some(Ask::OpenRun(place, run.chat, run.bot, run.session));
            }
            if !self.from_automation && ui.button("Automation details").clicked() {
                action = Some(Ask::Automation(row.schedule.id));
            }
        });
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt(("run-detail", self.key))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(destination(run, bots))
                    .on_hover_text(run.bot.to_string());
                ui.add(
                    egui::Label::new(RichText::new(run.workspace.display().to_string()).weak())
                        .wrap(),
                );
                ui.weak(format!("Scheduled for  {}", stamp(run.slot_ms)));
                ui.weak(format!("Started  {}", stamp(run.created_ms)));
                if let Some(error) = &run.error {
                    let state = Status::of(run);
                    if state.skipped() || state == Status::Waiting {
                        ui.label(error);
                    } else {
                        ui.colored_label(p.destructive, error);
                    }
                }
                let Some(content) = &self.content else {
                    crate::motion::spinner(ui);
                    return;
                };
                let data = match content {
                    Ok(data) => data,
                    Err(error) => {
                        ui.colored_label(p.destructive, error.to_string());
                        if ui.button("Retry").clicked() {
                            self.observed = None;
                            ui.ctx().request_repaint();
                        }
                        return;
                    }
                };
                ui.weak(format!("Agent  {:?}", data.provider));
                let setup = data.setup.as_ref();
                let setup_output = setup.and_then(|setup| setup.output.as_ref());
                let Some(turn) = &data.turn else {
                    if let Some(output) = &data.precheck {
                        printed(ui, "Precheck output", output);
                    }
                    if let Some(output) = setup_output {
                        printed(ui, "Setup output", output);
                    }
                    if Status::of(run).skipped() {
                        return;
                    }
                    if Status::of(run) == Status::Running && setup.is_some_and(|setup| setup.active)
                    {
                        ui.add_space(10.);
                        ui.label("The setup script runs in this worktree. The agent starts once it has ended without an error.");
                        if ui.button("Stop this run").clicked() {
                            action = Some(Ask::StopSetup(run.id));
                        }
                        return;
                    }
                    ui.weak(match (run.in_terminal, run.session) {
                        (true, Some(_)) => "Open its terminal to read what the agent wrote.",
                        (true, None) => "No terminal was opened for this run.",
                        _ => "No turn was recorded for this run.",
                    });
                    return;
                };
                if let Some(finished) = turn.finished_ms {
                    ui.weak(format!("Finished  {}", stamp(finished)));
                    if let Some(elapsed) = finished.checked_sub(turn.created_ms) {
                        ui.weak(format!("Duration  {:.1}s", elapsed as f64 / 1000.));
                    }
                }
                if let Some(error) = &turn.error
                    && run.error.as_ref() != Some(error)
                {
                    ui.colored_label(p.destructive, error);
                }
                ui.add_space(10.);
                ui.label(RichText::new("Output").strong());
                if turn.answer.is_empty() {
                    ui.weak(if Status::of(run) == Status::Running {
                        "Waiting for output…"
                    } else {
                        "No output was recorded."
                    });
                } else {
                    let end = turn
                        .answer
                        .floor_char_boundary(self.limit.min(turn.answer.len()));
                    ui.add(
                        egui::Label::new(
                            RichText::new(&turn.answer[..end]).text_style(super::output()),
                        )
                        .wrap()
                        .selectable(true),
                    );
                    if end < turn.answer.len() && ui.button("Show more output").clicked() {
                        self.limit = self.limit.saturating_add(CHUNK);
                    }
                }
                ui.add_space(8.);
                egui::CollapsingHeader::new("Original prompt")
                    .id_salt(("run-prompt", self.key))
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(&turn.prompt).text_style(super::output()),
                            )
                            .wrap()
                            .selectable(true),
                        );
                    });
                if let Some(output) = setup_output {
                    printed(ui, "Setup output", output);
                }
            });
        (false, action)
    }
}
