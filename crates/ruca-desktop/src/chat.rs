use eframe::egui;
use ruca_sessions::{
    Store, Uuid,
    chat::{Conversation, Provider, Turn, bots::Bot},
};
use std::{
    io,
    path::Path,
    sync::mpsc,
    time::{Duration, Instant},
};

pub(super) struct Chat {
    provider: Provider,
    current: Option<Uuid>,
    bot: Option<Uuid>,
    bots: Vec<Bot>,
    list: Vec<Conversation>,
    turns: Vec<Turn>,
    prompt: String,
    pending: Option<mpsc::Receiver<io::Result<Uuid>>>,
    updated: Option<Instant>,
    loaded: bool,
    before: Option<u64>,
    error: Option<String>,
}

impl Default for Chat {
    fn default() -> Self {
        Self {
            provider: Provider::Codex,
            current: None,
            bot: None,
            bots: vec![],
            list: vec![],
            turns: vec![],
            prompt: String::new(),
            pending: None,
            updated: None,
            loaded: false,
            before: None,
            error: None,
        }
    }
}
impl Chat {
    fn load(&mut self, cwd: &Path) -> io::Result<()> {
        let chats = Store::open_default()?.chats()?;
        let path = cwd.canonicalize()?;
        self.list = chats
            .list()?
            .into_iter()
            .filter(|c| c.cwd == path)
            .collect();
        self.bots = chats
            .bots()?
            .into_iter()
            .filter(|b| b.cwd == path)
            .collect();
        if !self.loaded {
            self.current = self.list.first().map(|c| c.id);
            self.loaded = true;
        }
        self.turns = match self.current {
            Some(id) => chats.history(id, self.before, 25)?,
            None => vec![],
        };
        Ok(())
    }
    pub(super) fn show(&mut self, ui: &mut egui::Ui, cwd: &Path) {
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(result) => {
                    self.pending = None;
                    self.updated = None;
                    match result {
                        Ok(id) => {
                            self.current = Some(id);
                            self.prompt.clear();
                            self.error = None;
                            self.before = None;
                        }
                        Err(e) => self.error = Some(e.to_string()),
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.pending = None;
                    self.error = Some("Chat launcher ended unexpectedly".into());
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if self
            .updated
            .is_none_or(|t| t.elapsed() >= Duration::from_millis(700))
        {
            self.updated = Some(Instant::now());
            if let Err(e) = self.load(cwd) {
                self.error = Some(e.to_string());
            }
        }
        let active = self
            .turns
            .last()
            .is_some_and(|t| matches!(t.state.as_str(), "running" | "queued"));
        let selected = self.list.iter().find(|c| Some(c.id) == self.current);
        let label = |c: &Conversation| {
            let short = &c.id.to_string()[..8];
            match &c.title {
                Some(t) => format!(
                    "{:?} · {} · {short}",
                    c.provider,
                    t.split_whitespace().collect::<Vec<_>>().join(" ")
                ),
                None => format!("{:?} · {short}", c.provider),
            }
        };
        let agent = selected.map_or(self.provider, |c| c.provider);
        let previous = self.current;
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(self.pending.is_none(), |ui| {
                egui::ComboBox::from_id_salt("conversation")
                    .selected_text(selected.map_or_else(|| "New conversation".into(), label))
                    .show_ui(ui, |ui| {
                        for c in &self.list {
                            ui.selectable_value(&mut self.current, Some(c.id), label(c));
                        }
                    });
                if ui.button("New conversation").clicked() {
                    self.current = None;
                }
                if self.current.is_none() {
                    egui::ComboBox::from_id_salt("chat-provider")
                        .selected_text(
                            self.bots
                                .iter()
                                .find(|b| Some(b.id) == self.bot)
                                .map_or_else(
                                    || format!("{:?}", self.provider),
                                    |b| b.role.name.clone(),
                                ),
                        )
                        .show_ui(ui, |ui| {
                            for provider in [Provider::Codex, Provider::Claude] {
                                if ui
                                    .selectable_label(
                                        self.bot.is_none() && self.provider == provider,
                                        format!("{provider:?}"),
                                    )
                                    .clicked()
                                {
                                    self.provider = provider;
                                    self.bot = None;
                                }
                            }
                            if !self.bots.is_empty() {
                                ui.separator();
                            }
                            for b in &self.bots {
                                ui.selectable_value(&mut self.bot, Some(b.id), &b.role.name)
                                    .on_hover_text(&b.role.purpose);
                            }
                        });
                }
            });
        });
        if previous != self.current {
            self.before = None;
            self.updated = None;
            self.turns.clear();
            self.error = None;
            ui.ctx().request_repaint();
            return;
        }
        if self.turns.len() == 25 && ui.button("Earlier turns").clicked() {
            self.before = self.turns.first().map(|t| t.number);
            self.updated = None;
        }
        if self.before.is_some() && ui.button("Latest turns").clicked() {
            self.before = None;
            self.updated = None;
        }
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt(("conversation-history", self.current, self.before))
            .max_height((ui.available_height() - 120.).max(40.))
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for t in &self.turns {
                    ui.strong("You");
                    ui.label(&t.prompt);
                    ui.strong(format!("{agent:?}"));
                    if !t.answer.is_empty() {
                        ui.label(&t.answer);
                    }
                    if let Some(e) = &t.error {
                        ui.colored_label(ui.visuals().error_fg_color, e);
                    }
                    if t.state == "running" || t.state == "queued" {
                        ui.weak(&t.state);
                    }
                    ui.separator();
                }
            });
        if let Some(e) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, e);
        }
        let editable = self.pending.is_none() && !active && self.before.is_none();
        ui.add_enabled(
            editable,
            egui::TextEdit::multiline(&mut self.prompt)
                .hint_text("Message")
                .desired_rows(3)
                .desired_width(f32::INFINITY),
        );
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    editable && !self.prompt.trim().is_empty(),
                    egui::Button::new("Send"),
                )
                .clicked()
            {
                let (tx, rx) = mpsc::channel();
                self.pending = Some(rx);
                let prompt = self.prompt.clone();
                let provider = self.provider;
                let bot = self.bot;
                let current = self.current;
                let cwd = cwd.to_owned();
                let ctx = ui.ctx().clone();
                std::thread::spawn(move || {
                    let result = (|| {
                        let chats = Store::open_default()?.chats()?;
                        if current.is_none()
                            && let Some(id) = bot
                        {
                            return Ok(chats
                                .run_task(id, &prompt, false, &std::env::current_exe()?)?
                                .0);
                        }
                        if current.is_none() {
                            provider.executable()?;
                        }
                        let id = match current {
                            Some(id) => id,
                            None => chats.create(&cwd, provider)?,
                        };
                        chats.send(id, &prompt, &std::env::current_exe()?)?;
                        Ok(id)
                    })();
                    let _ = tx.send(result);
                    ctx.request_repaint();
                });
            }
            if active
                && ui.button("Stop turn").clicked()
                && let Some(id) = self.current
                && let Err(e) = Store::open_default()
                    .and_then(|s| s.chats())
                    .and_then(|c| c.cancel(id))
            {
                self.error = Some(e.to_string());
            }
        });
        ui.ctx().request_repaint_after(Duration::from_millis(700));
    }
}
