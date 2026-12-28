//! The cards for what an MCP server asks through its agent: a form to fill in, or a page to open.
use super::{
    Answer, RichText, TextEdit, Ui, appearance, controls, egui, hidden, keys, named, scroll, tall,
};
use ruca_sessions::chat::asks::form::{Entry, Form, Kind, Page};
use std::mem;

const FORM: &str = "asks for your answer";
const PAGE: &str = "asks you to open a page";

/// A form with its hidden characters written out, and what the user put in it so far.
pub(super) struct Filling {
    form: Form,
    entries: Vec<Entry>,
    /// Submit was pressed, so each field says what it still needs.
    tried: bool,
}

impl Filling {
    pub fn new(form: &Form) -> Self {
        let clean = |text: &mut String| *text = hidden::reveal(text);
        let mut form = form.clone();
        clean(&mut form.server);
        clean(&mut form.message);
        for field in &mut form.fields {
            field.title = Some(hidden::reveal(field.name()));
            field.about.iter_mut().for_each(clean);
            if let Kind::One(picks) | Kind::Many { picks, .. } = &mut field.kind {
                picks.iter_mut().for_each(|pick| clean(&mut pick.label));
            }
            if let Entry::Typed(typed) = &mut field.start {
                *typed = hidden::strip(typed, None, None).0;
            }
        }
        Self {
            entries: form
                .fields
                .iter()
                .map(|field| field.start.clone())
                .collect(),
            form,
            tried: false,
        }
    }

    pub fn title(&self) -> String {
        asks(&self.form.server, FORM)
    }

    /// What the user typed, with what it is for.
    pub fn written(&self) -> impl Iterator<Item = String> {
        let entries = self.form.fields.iter().zip(&self.entries);
        entries.filter_map(|(field, entry)| match entry {
            Entry::Typed(typed) if *entry != field.start && !typed.trim().is_empty() => {
                Some(format!("{}: {typed}", field.name()))
            }
            _ => None,
        })
    }

    pub fn show(&mut self, ui: &mut Ui, subagent: bool, ready: bool) -> Option<Answer> {
        let Self {
            form,
            entries,
            tried,
        } = self;
        let destructive = appearance::palette(ui).destructive;
        let most = tall(ui);
        let mut wrong = 0;
        // Enter in a text field goes on to the next field, and submits in the last one.
        let mut entered = false;
        scroll(ui, "form", most, |ui| {
            asker(ui, &form.server, FORM, subagent);
            if !form.fields.is_empty() {
                ui.weak("Do not enter passwords, keys or other secrets here.");
            }
            message(ui, &form.message);
            for (index, (field, entry)) in form.fields.iter().zip(entries.iter_mut()).enumerate() {
                ui.push_id(index, |ui| {
                    ui.add_space(6.0);
                    let need = if field.required {
                        "required"
                    } else {
                        "optional"
                    };
                    let name = format!("{} ({need})", field.name());
                    ui.add(egui::Label::new(RichText::new(&name).strong()).wrap());
                    if let Some(about) = &field.about {
                        ui.weak(about);
                    }
                    if let Some(rule) = field.rule() {
                        ui.weak(format!("Needs {rule}"));
                    }
                    match (&mut *entry, &field.kind) {
                        (Entry::Typed(typed), _) => {
                            let id = ui.id().with("typed");
                            if mem::replace(&mut entered, keys::enter(ui, id)) {
                                ui.memory_mut(|m| m.request_focus(id));
                            }
                            let edit = TextEdit::singleline(typed)
                                .id(id)
                                .return_key(None)
                                .desired_width(ui.available_width());
                            named(ui.add(edit), &format!("{}, {need}", field.name()));
                        }
                        (Entry::Picked(places), Kind::Many { picks, .. }) => {
                            for (place, pick) in picks.iter().enumerate() {
                                let mut on = places.contains(&place);
                                let row = ui.checkbox(&mut on, &pick.label);
                                if mem::take(&mut entered) {
                                    row.request_focus();
                                }
                                if row.clicked() {
                                    places.retain(|&other| other != place);
                                    if on {
                                        places.push(place);
                                    }
                                }
                            }
                        }
                        (Entry::Picked(places), Kind::One(picks)) => {
                            for (place, pick) in picks.iter().enumerate() {
                                let on = places.contains(&place);
                                let row = ui.radio(on, &pick.label);
                                if mem::take(&mut entered) {
                                    row.request_focus();
                                }
                                if row.clicked() {
                                    places.clear();
                                    // An optional choice can be taken back.
                                    if !on || field.required {
                                        places.push(place);
                                    }
                                }
                            }
                        }
                        (Entry::Picked(_), _) => {}
                    }
                });
                if let Err(why) = field.value(entry) {
                    wrong += 1;
                    if *tried {
                        ui.colored_label(destructive, why);
                    }
                }
            }
        });
        if *tried && wrong > 0 {
            let said = match wrong {
                1 => "Not sent yet: 1 field needs a change".to_owned(),
                wrong => format!("Not sent yet: {wrong} fields need a change"),
            };
            ui.colored_label(destructive, said);
        }
        let submit = if form.fields.is_empty() {
            "Accept"
        } else {
            "Submit"
        };
        let pressed = buttons(ui, submit, ready);
        match pressed.or((entered && ready).then_some(Answer::Once))? {
            Answer::Once => {
                *tried = true;
                (wrong == 0).then(|| Answer::Filled(entries.clone()))
            }
            answer => Some(answer),
        }
    }
}

pub(super) fn page(ui: &mut Ui, page: &Page, subagent: bool, ready: bool) -> Option<Answer> {
    let most = tall(ui);
    scroll(ui, "page", most, |ui| {
        // Its words come last, so that a long message cannot push the address out of sight.
        asker(ui, &page.server, PAGE, subagent);
        ui.weak("Site");
        ui.add(egui::Label::new(RichText::new(&page.host).strong()).wrap());
        ui.weak("Full address");
        ui.add(super::mono(&page.url));
        ui.weak(if page.completed {
            "The server says that this page is already done. You need not open it."
        } else {
            "Open it only if you know this site and expected this. It opens in your browser."
        });
        message(ui, &page.message);
    });
    let yes = if page.completed {
        "Continue"
    } else {
        "Open page"
    };
    buttons(ui, yes, ready)
}

/// [`Page`] with its hidden characters written out. Its address has none.
pub(super) fn clean(page: &Page) -> Page {
    Page {
        server: hidden::reveal(&page.server),
        message: hidden::reveal(&page.message),
        ..page.clone()
    }
}

pub(super) fn title(page: &Page) -> String {
    asks(&page.server, PAGE)
}

fn asks(server: &str, what: &str) -> String {
    format!("The MCP server {server} {what}")
}

fn asker(ui: &mut Ui, server: &str, what: &str, subagent: bool) {
    ui.add(egui::Label::new(RichText::new(asks(server, what)).strong()).wrap());
    if subagent {
        ui.weak("Used by a subagent");
    }
}

fn message(ui: &mut Ui, message: &str) {
    ui.weak("The words below come from this server, not from the agent or Ruca.");
    ui.add(egui::Label::new(message).wrap());
}

/// [`Answer::Once`] for the first button.
fn buttons(ui: &mut Ui, yes: &str, ready: bool) -> Option<Answer> {
    let mut answer = None;
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        if controls::primary_button(ui, ready, yes).clicked() {
            answer = Some(Answer::Once);
        }
        for (label, no) in [
            ("Decline", Answer::Deny(None)),
            ("Dismiss", Answer::Dismiss),
        ] {
            if ui.add_enabled(ready, egui::Button::new(label)).clicked() {
                answer = Some(no);
            }
        }
    });
    answer
}

#[cfg(test)]
mod tests;
