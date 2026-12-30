use super::*;

#[derive(Clone)]
enum Ask {
    Remove(String, Binding),
    Start(Grant),
}

#[derive(Clone)]
struct Draft {
    scope: String,
    original: Option<Binding>,
    binding: Binding,
}

#[derive(Clone)]
pub(crate) struct Editor {
    adding: Option<Draft>,
    stage: Stage,
    ask: Option<Ask>,
    checked: BTreeMap<String, bool>,
}

impl Default for Editor {
    fn default() -> Self {
        Self {
            adding: None,
            ask: None,
            stage: Stage::Runtime,
            checked: BTreeMap::new(),
        }
    }
}

impl Editor {
    pub(in crate::settings) fn show(
        &mut self,
        ui: &mut Ui,
        settings: &mut Settings,
        project: &Project,
        groups: &[Group],
        workspace: Option<&PathBuf>,
    ) -> Option<Grant> {
        let to = Destination::new(project, groups, workspace);
        let saved = &mut settings.project_variables;
        group(ui, TITLE, |ui| {
            quiet(
                ui,
                "Save references to environment variables on this computer. Group references appear in every member project. Values are never entered here.",
            );
            let rows = to.rows(saved);
            let scopes = to.scopes();
            if self
                .adding
                .as_ref()
                .is_some_and(|draft| !scopes.iter().any(|(key, _)| key == &draft.scope))
            {
                self.adding = None;
            }
            for (key, label) in scopes {
                ui.push_id(&key, |ui| {
                    ui.strong(&label);
                    if let Some(entries) = saved.get(&key) {
                        for binding in entries {
                            ui.push_id((&binding.target, binding.stage.label()), |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    if binding.valid() {
                                        ui.monospace(binding.label());
                                        if let Some(found) = self.checked.get(&binding.source) {
                                            ui.weak(if *found { "Available" } else { "Missing" });
                                        }
                                    } else {
                                        ui.weak("Invalid variable reference");
                                    }
                                    if self.adding.is_none() {
                                        if binding.valid() && ui.button("Edit reference…").clicked()
                                        {
                                            self.adding = Some(Draft {
                                                scope: key.clone(),
                                                original: Some(binding.clone()),
                                                binding: binding.clone(),
                                            });
                                        }
                                        if ui.button("Remove reference…").clicked() {
                                            self.ask =
                                                Some(Ask::Remove(key.clone(), binding.clone()));
                                        }
                                    }
                                });
                            });
                        }
                    }
                    let count = saved.get(&key).map_or(0, Vec::len);
                    if self.adding.is_none()
                        && ui
                            .add_enabled(count < LIMIT, egui::Button::new("Add reference…"))
                            .clicked()
                    {
                        self.adding = Some(Draft {
                            scope: key.clone(),
                            original: None,
                            binding: Binding::default(),
                        });
                    }
                    if let Some(draft) = &mut self.adding
                        && draft.scope == key
                    {
                        if form(ui, draft, &rows) {
                            let entries = saved.entry(key.clone()).or_default();
                            if let Some(before) = &draft.original {
                                if let Some(found) = entries.iter_mut().find(|item| *item == before)
                                {
                                    *found = draft.binding.clone();
                                }
                            } else if count < LIMIT {
                                entries.push(draft.binding.clone());
                            }
                            self.adding = None;
                            self.checked.clear();
                        } else if ui.button("Cancel reference").clicked() {
                            self.adding = None;
                        }
                    }
                });
            }
            if !rows.is_empty() && self.adding.is_none() {
                controls::rule(ui);
                if !valid(&rows) {
                    quiet(
                        ui,
                        "Remove invalid or duplicate target names before starting a terminal.",
                    );
                } else {
                    if ui.button("Check references").clicked() {
                        self.checked = rows
                            .iter()
                            .map(|b| {
                                (
                                    b.source.clone(),
                                    shell_env::is_set(&b.source)
                                        || std::env::var_os(&b.source)
                                            .is_some_and(|v| !v.is_empty()),
                                )
                            })
                            .collect();
                    }
                    quiet(
                        ui,
                        "These references apply only when you start a terminal here. Existing terminals keep their environment.",
                    );
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Use for");
                        for stage in [Stage::Build, Stage::Runtime] {
                            ui.selectable_value(&mut self.stage, stage, stage.label());
                        }
                    });
                    if to.workspace.is_none() {
                        quiet(
                            ui,
                            "Open a workspace in this project to start a terminal here.",
                        );
                    }
                    let eligible = rows.iter().any(|b| b.stage.includes(self.stage));
                    if !eligible {
                        quiet(ui, "No references match this stage.");
                    }
                    if ui
                        .add_enabled(
                            eligible && to.workspace.is_some(),
                            egui::Button::new("Review terminal access…"),
                        )
                        .clicked()
                    {
                        self.ask = Grant::review(&to, self.stage, &rows).map(Ask::Start);
                    }
                }
            }
        });
        self.confirm(ui.ctx(), &to, saved)
    }

    fn confirm(
        &mut self,
        ctx: &egui::Context,
        to: &Destination,
        saved: &mut References,
    ) -> Option<Grant> {
        let (title, text, button) = match self.ask.as_ref()? {
            Ask::Remove(key, b) => {
                let scope = to.scopes().into_iter().find(|(s, _)| s == key)?.1;
                let what = if b.valid() {
                    b.label()
                } else {
                    "Invalid reference".to_owned()
                };
                (
                    "Remove this variable reference?",
                    format!(
                        "{scope}\n{what}\n\nThis removes the reference for all matching workspaces. The environment and running terminals remain unchanged."
                    ),
                    "Remove reference",
                )
            }
            Ask::Start(grant) => (
                "Share with one local terminal?",
                grant.description(),
                "Start terminal",
            ),
        };
        let answer = controls::confirm_always(ctx, "project-secret-access", title, &text, button)?;
        let ask = self.ask.take()?;
        if !matches!(answer, controls::Answer::Confirm { .. }) {
            return None;
        }
        match ask {
            Ask::Remove(key, binding) => {
                let bindings = saved.get_mut(&key)?;
                bindings.retain(|b| b != &binding);
                if bindings.is_empty() {
                    saved.remove(&key);
                }
                self.checked.clear();
                None
            }
            Ask::Start(grant) => {
                let current = Grant::review(to, self.stage, &to.rows(saved));
                current.filter(|now| *now == grant)
            }
        }
    }
}

fn form(ui: &mut Ui, editing: &mut Draft, rows: &[Binding]) -> bool {
    let draft = &mut editing.binding;
    quiet(
        ui,
        "Use uppercase names, never values. Credential names can end in KEY, TOKEN, SECRET, PASSWORD, ID, URL or DSN.",
    );
    for (title, hint, field) in [
        (
            "Local environment name",
            "MY_SERVICE_TOKEN",
            &mut draft.source,
        ),
        ("Name in the terminal", "SERVICE_TOKEN", &mut draft.target),
    ] {
        let label = ui.label(title);
        ui.add(
            egui::TextEdit::singleline(field)
                .hint_text(hint)
                .char_limit(96),
        )
        .labelled_by(label.id);
    }
    ui.horizontal_wrapped(|ui| {
        ui.checkbox(&mut draft.required, "Required");
        for stage in [Stage::Both, Stage::Build, Stage::Runtime] {
            ui.selectable_value(&mut draft.stage, stage, stage.label());
        }
    });
    let unique = !rows
        .iter()
        .any(|row| editing.original.as_ref() != Some(row) && draft.overlaps(row));
    if !unique {
        quiet(ui, "The target name is already in use for this stage.");
    }
    ui.add_enabled(draft.valid() && unique, egui::Button::new("Save reference"))
        .clicked()
}
