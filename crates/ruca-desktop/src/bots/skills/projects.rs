//! Connecting a project gives this bot its skills, including subsequent changes.
//! The list of folders and scope are shown before accepting the link.
use super::{Bot, Job, Provider, RichText, Store, Ui, controls, egui, theme};
use ruca_sessions::{
    Uuid,
    chat::bots::own_skills::projects::{Project, Review},
};

#[derive(Default)]
pub(super) struct Links {
    bot: Option<Uuid>,
    list: Option<Vec<Project>>,
    loading: Option<Job<Vec<Project>>>,
    saving: Option<Job<()>>,
    reviewing: Option<Job<Review>>,
    review: Option<Review>,
    error: Option<String>,
    filter: String,
}

impl Links {
    pub(super) fn ui(&mut self, ui: &mut Ui, sessions: &Store, bot: &Bot, free: bool) {
        let id = bot.id;
        if self.bot != Some(id) {
            *self = Self {
                bot: Some(id),
                ..Self::default()
            };
        }
        if let Some(result) = self.saving.as_ref().and_then(Job::poll) {
            self.saving = None;
            self.list = None;
            self.error = result.err().map(|e| e.to_string());
        }
        if let Some(result) = self.loading.as_ref().and_then(Job::poll) {
            self.loading = None;
            match result {
                Ok(list) => self.list = Some(list),
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        if let Some(result) = self.reviewing.as_ref().and_then(Job::poll) {
            self.reviewing = None;
            match result {
                Ok(review) => self.review = Some(review),
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        ui.collapsing("Linked skill projects", |ui| {
            ui.weak("Choose a local project to use its .agents/skills folder or, if empty, .claude/skills. Unlinking leaves the project intact.");
            if let Some(message) = &self.error {
                ui.colored_label(theme::palette(ui.ctx()).destructive, message);
            }
            let free = free && self.saving.is_none() && self.reviewing.is_none() && self.loading.is_none();
            if free && (self.list.is_none() && self.error.is_none() || controls::ghost_button(ui,true,"Refresh projects").clicked()) {
                self.error = None;
                self.review = None;
                let store = sessions.clone();
                self.loading = Some(Job::start(ui.ctx(), move || store.chats()?.bot_skill_projects(id)));
                return;
            }
            if !free { crate::motion::spinner(ui); }
            if let Some(review) = self.review.as_ref() {
                ui.label(RichText::new("Review project skills").strong());
                ui.add(egui::Label::new(review.folder.display().to_string()).wrap());
                ui.add(egui::Label::new(review.names.join(", ")).wrap());
                ui.weak(if bot.provider == Provider::Gemini {
                    "These skills and future updates appear in this bot’s slash list. You review and insert each skill before sending."
                } else {
                    "This bot loads the project’s skills on future turns, including automations. A skill may run scripts. Link only projects whose authors and future changes you trust."
                });
                ui.horizontal(|ui|{
                    if ui.add_enabled(free,egui::Button::new("Link project")).clicked() {
                        let store = sessions.clone();
                        let review = self.review.take().unwrap();
                        self.saving = Some(Job::start(ui.ctx(), move || store.chats()?.link_bot_project(&review)));
                    }
                    if controls::ghost_button(ui,free,"Cancel").clicked() { self.review = None; }
                });
                return;
            }
            let Some(list) = self.list.as_ref() else { return };
            if list.is_empty() { ui.weak("Add a local project to Ruca first."); return; }
            if list.len() > 6 {
                ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("Search projects"));
            }
            let query = self.filter.trim().to_lowercase();
            egui::ScrollArea::vertical().max_height(194.).show(ui, |ui| {
                for project in list.iter().filter(|p| p.title.to_lowercase().contains(&query)) {
                    ui.push_id(&project.path, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            let label = if project.linked { "Unlink" } else { "Review" };
                            let button = controls::ghost_button(ui,free,&format!("{label} {}",project.title))
                                .on_hover_text(project.path.display().to_string());
                            if button.clicked() {
                                self.error = None;
                                let store = sessions.clone();
                                let path = project.path.clone();
                                if project.linked {
                                    self.saving = Some(Job::start(ui.ctx(), move || store.chats()?.unlink_bot_project(id,&path)));
                                } else {
                                    self.reviewing = Some(Job::start(ui.ctx(), move || store.chats()?.review_bot_project(id,&path)));
                                }
                            }
                        });
                    });
                }
            });
        });
    }
}
