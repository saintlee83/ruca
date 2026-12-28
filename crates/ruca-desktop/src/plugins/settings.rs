//! The settings a plugin declares, edited by its owner. Text and numbers are saved when the
//! field is left, so a half-typed value never is, and one that could not be saved stays in
//! its field with the reason.

use super::{plain, plain_block};
use crate::controls;
use crate::icons::Icon;
use crate::job::Job;
use crate::theme;
use eframe::egui::{self, RichText, Ui};
use ruca_plugins::{Action, Setting, SettingKind};
use ruca_workspace::Store;
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use std::io;

const CONTROL: f32 = 224.0;

/// A plugin's key and one of its settings.
type At = (String, String);

struct Write {
    at: At,
    /// None goes back to the default.
    value: Option<Value>,
    /// What was typed, to give back if it cannot be saved.
    typed: Option<(SettingKind, String)>,
}

#[derive(Default)]
pub(super) struct Edits {
    drafts: BTreeMap<At, (SettingKind, String)>,
    errors: BTreeMap<At, String>,
    /// Saved one after another, in the order they were made.
    queue: VecDeque<Write>,
    saving: Option<(Write, Job<()>)>,
    /// Saved, and not in what was read yet.
    settled: Vec<Write>,
}

fn parsed(kind: SettingKind, text: &str) -> Result<Option<Value>, &'static str> {
    // An emptied field goes back to the default.
    if text.is_empty() {
        return Ok(None);
    }
    if kind == SettingKind::String {
        return Ok(Some(text.into()));
    }
    let text = text.trim();
    if let Ok(whole) = text.parse::<i64>() {
        return Ok(Some(whole.into()));
    }
    let number = text.parse().ok().and_then(serde_json::Number::from_f64);
    number.map(|n| Some(n.into())).ok_or("Enter a number.")
}

/// A value as its field shows it.
fn written(value: Option<&Value>) -> String {
    match value {
        None => String::new(),
        Some(Value::String(text)) => plain_block(text),
        Some(value) => value.to_string(),
    }
}

impl Edits {
    pub(super) fn unsent(&self) -> bool {
        self.drafts
            .values()
            .any(|(_, text)| !text.trim().is_empty())
    }

    /// What was read now holds every settled edit.
    pub fn read_again(&mut self) {
        self.settled.clear();
    }

    fn write(&mut self, at: At, value: Option<Value>, typed: Option<(SettingKind, String)>) {
        self.errors.remove(&at);
        self.queue.push_back(Write { at, value, typed });
    }

    fn commit(&mut self, at: At) {
        let Some((kind, text)) = self.drafts.remove(&at) else {
            return;
        };
        match parsed(kind, &text) {
            Ok(value) => self.write(at, value, Some((kind, text))),
            Err(why) => {
                self.errors.insert(at.clone(), why.to_owned());
                self.drafts.insert(at, (kind, text));
            }
        }
    }

    /// Saves the next edit: whether one was just saved, and why one failed when the page of
    /// its plugin, `on_page`, is not there to say so.
    pub fn poll(
        &mut self,
        ctx: &egui::Context,
        store: &Store,
        on_page: Option<&str>,
    ) -> (bool, Option<String>) {
        // A page left with a field still being edited.
        let left: Vec<At> = self
            .drafts
            .keys()
            .filter(|at| on_page != Some(&at.0) && !self.errors.contains_key(*at))
            .cloned()
            .collect();
        for at in left {
            self.commit(at);
        }
        let (mut saved, mut failed) = (false, None);
        if let Some(done) = self.saving.as_ref().and_then(|(_, job)| job.poll())
            && let Some((write, _)) = self.saving.take()
        {
            match done {
                Ok(()) => {
                    saved = true;
                    self.settled.push(write);
                }
                // A newer edit of the same setting makes this failure out of date.
                Err(_)
                    if self.drafts.contains_key(&write.at)
                        || self.queue.iter().any(|newer| newer.at == write.at) => {}
                Err(e) => {
                    let why = if e.kind() == io::ErrorKind::InvalidInput {
                        plain(&e.to_string())
                    } else {
                        "Could not save this setting. Try again.".to_owned()
                    };
                    if on_page != Some(&write.at.0) {
                        failed = Some(why.clone());
                    }
                    if let Some(typed) = write.typed {
                        self.drafts.insert(write.at.clone(), typed);
                    }
                    self.errors.insert(write.at, why);
                }
            }
        }
        if self.saving.is_none()
            && let Some(write) = self.queue.pop_front()
        {
            let store = store.clone();
            let action = Action::Setting {
                plugin: write.at.0.clone(),
                key: Some(write.at.1.clone()),
                reset: write.value.is_none(),
                value: write.value.as_ref().map(Value::to_string),
            };
            let job = Job::start(ctx, move || ruca_plugins::run(&store, action).map(drop));
            self.saving = Some((write, job));
        }
        (saved, failed)
    }

    /// The newest edit of a setting that what was read does not hold yet.
    fn pending(&self, at: &At) -> Option<&Write> {
        let saving = self.saving.iter().map(|(write, _)| write);
        self.settled
            .iter()
            .chain(saving)
            .chain(&self.queue)
            .rfind(|write| write.at == *at)
    }

    pub fn row(&mut self, ui: &mut Ui, plugin: &str, setting: &Setting) {
        let p = theme::palette(ui.ctx());
        let at = (plugin.to_owned(), setting.key.clone());
        let (value, changed, invalid) = match self.pending(&at) {
            Some(write) => (
                write.value.clone().or_else(|| setting.default.clone()),
                write.value.is_some() && write.value != setting.default,
                false,
            ),
            None => (setting.value.clone(), setting.changed, setting.invalid),
        };
        // A secret is never drawn, not even one just typed.
        let value = value.filter(|_| !setting.secret);
        let title = plain(&setting.title);
        let stacked = setting.multiline && setting.choices.is_empty() && !setting.secret;
        let beside = if stacked { 0.0 } else { CONTROL + 16.0 };
        let label = ui
            .horizontal(|ui| {
                let label = ui.vertical(|ui| {
                    ui.set_width((ui.available_width() - beside).max(80.0));
                    let label = ui.horizontal(|ui| {
                        // Without a default, emptying a plain field is the way back.
                        let known = setting.default.is_some()
                            || setting.secret
                            || invalid
                            || !setting.choices.is_empty()
                            || setting.kind == SettingKind::Boolean;
                        let resets = changed && known;
                        let width = ui.available_width() - if resets { 28.0 } else { 0.0 };
                        let label = ui.scope(|ui| {
                            ui.set_max_width(width);
                            let title = RichText::new(&title).size(13.5);
                            ui.add(egui::Label::new(title).truncate())
                        });
                        let name = format!("Reset {title} to default");
                        let icon = Icon::RotateCcw;
                        if resets
                            && controls::small_icon_button_tip(ui, icon, &name, "Reset").clicked()
                        {
                            self.drafts.remove(&at);
                            self.write(at.clone(), None, None);
                            ui.ctx().request_repaint();
                        }
                        label.inner
                    });
                    let description = plain(&setting.description);
                    if !description.is_empty() {
                        let text = RichText::new(description).size(12.0);
                        ui.label(text.color(p.muted_foreground));
                    }
                    label.inner
                });
                if !stacked {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        self.control(ui, &at, setting, value.as_ref(), changed, label.inner.id);
                    });
                }
                label.inner
            })
            .inner;
        if stacked {
            self.control(ui, &at, setting, value.as_ref(), changed, label.id);
        }
        let stale = "The saved value no longer fits this setting. Change it or reset it.";
        let why = self.errors.get(&at).map(String::as_str);
        if let Some(why) = why.or(invalid.then_some(stale)) {
            ui.label(RichText::new(why).size(12.0).color(p.destructive));
        }
    }

    fn control(
        &mut self,
        ui: &mut Ui,
        at: &At,
        setting: &Setting,
        value: Option<&Value>,
        changed: bool,
        label: egui::Id,
    ) {
        let id = egui::Id::new(("plugin-setting", at));
        // Only that there is one can be told of a secret.
        let hint = if setting.secret && changed {
            "Saved".to_owned()
        } else {
            plain(&setting.placeholder)
        };
        if !setting.choices.is_empty() {
            let chosen = setting.choices.iter().find(|(choice, _)| {
                value.is_some_and(|v| v == choice || v.is_number() && v.as_f64() == choice.as_f64())
            });
            let shown = chosen.map_or(hint, |(_, label)| plain(label));
            let mut picked = None;
            let combo = egui::ComboBox::from_id_salt(id)
                .width(CONTROL)
                .truncate()
                .selected_text(shown)
                .show_ui(ui, |ui| {
                    for choice in &setting.choices {
                        let current = chosen.is_some_and(|c| std::ptr::eq(c, choice));
                        if ui.selectable_label(current, plain(&choice.1)).clicked() && !current {
                            picked = Some(choice.0.clone());
                        }
                    }
                })
                .response;
            controls::label_combo(&combo, label);
            if picked.is_some() {
                self.write(at.clone(), picked, None);
                ui.ctx().request_repaint();
            }
            return;
        }
        if setting.kind == SettingKind::Boolean {
            let mut on = value == Some(&Value::Bool(true));
            if controls::switch(ui, &mut on, &plain(&setting.title)).changed() {
                self.write(at.clone(), Some(on.into()), None);
                ui.ctx().request_repaint();
            }
            return;
        }
        let shown = written(value);
        let draft = self.drafts.get(at).map(|(_, text)| text.clone());
        let mut text = draft.unwrap_or_else(|| shown.clone());
        let field = if setting.multiline && !setting.secret {
            egui::TextEdit::multiline(&mut text)
                .desired_rows(3)
                .desired_width(f32::INFINITY)
        } else {
            egui::TextEdit::singleline(&mut text)
                .password(setting.secret)
                .desired_width(CONTROL)
        };
        let longest = setting.max_length.unwrap_or(10_000);
        let field = ui
            .add(field.id(id).hint_text(hint).char_limit(longest))
            .labelled_by(label);
        if field.changed() {
            self.errors.remove(at);
            if text == shown {
                self.drafts.remove(at);
            } else {
                self.drafts.insert(at.clone(), (setting.kind, text));
            }
        }
        // One refused before waits for another change, or for Enter.
        if field.lost_focus() || !field.has_focus() && !self.errors.contains_key(at) {
            self.commit(at.clone());
        }
        if !self.queue.is_empty() {
            ui.ctx().request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_does_not_replace_a_newer_edit_of_the_same_setting() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("profile"));
        let ctx = egui::Context::default();
        for queued in [true, false] {
            let at: At = ("acme.counter".into(), "count".into());
            let write = |text: &str| Write {
                at: at.clone(),
                value: Some(text.into()),
                typed: Some((SettingKind::Integer, text.into())),
            };
            let mut edits = Edits::default();
            assert!(!edits.unsent());
            let failing = Job::start(&ctx, || Err(io::ErrorKind::InvalidInput.into()));
            edits.saving = Some((write("12"), failing));
            if queued {
                edits.queue.push_back(write("7"));
            } else {
                edits
                    .drafts
                    .insert(at.clone(), (SettingKind::Integer, "7".into()));
            }
            while edits
                .saving
                .as_ref()
                .is_some_and(|(w, _)| w.value == Some("12".into()))
            {
                edits.poll(&ctx, &store, Some("acme.counter"));
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            assert!(edits.errors.is_empty());
            let draft = edits.drafts.get(&at).map(|(_, text)| text.as_str());
            assert_eq!(draft, (!queued).then_some("7"));
            if let Some((_, job)) = &edits.saving {
                while job.poll().is_none() {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
            }
        }
        Ok(())
    }
}
