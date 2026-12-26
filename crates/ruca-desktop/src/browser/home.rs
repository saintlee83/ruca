//! Orca's Default home page: where a browser tab starts that the user opens without an address.
use super::{Browser, Uuid, egui, named_address};
use crate::{
    settings::{named, quiet, row},
    tabs::{Tab, Tabs},
};
use egui::{Button, Key, TextEdit, Ui};

pub(crate) const LABEL: &str = "Default home page";

impl Tabs {
    /// A new tab at the page `home`, or an empty one if that is no address Ruca opens.
    pub(crate) fn new_browser(&mut self, home: &str) -> Tab {
        let Some(url) = named_address(home) else {
            return Tab::new_browser();
        };
        // The address is selected, so that typing goes elsewhere as in an empty tab.
        let mut browser = Browser {
            focus_address: true,
            ..Default::default()
        };
        #[cfg(target_os = "macos")]
        browser.navigate(url);
        // A page opens in a window of its own here, over the field, so the user has to ask for it.
        #[cfg(not(target_os = "macos"))]
        {
            browser.url = url.into();
        }
        let id = Uuid::new_v4();
        self.browser_pages.open.insert(id, browser);
        Tab::BrowserPage(id)
    }
}

/// What is typed for the home page, and whether it was refused.
#[derive(Clone, Default)]
struct Draft {
    text: String,
    refused: bool,
}

pub(crate) fn settings(ui: &mut Ui, home: &mut String) {
    let id = ui.make_persistent_id("browser-home-page");
    let mut draft = ui.data(|d| d.get_temp(id)).unwrap_or_else(|| Draft {
        text: home.clone(),
        refused: false,
    });
    let about = if cfg!(target_os = "macos") {
        "Opens in new browser tabs. Leave it blank for an empty tab."
    } else {
        "Stands ready in the address field of new browser tabs. Leave it blank for an empty field."
    };
    let save = row(ui, LABEL, about, |ui| {
        let width = (ui.available_width() - 76.0).clamp(60.0, 320.0);
        let field = TextEdit::singleline(&mut draft.text)
            .hint_text("https://example.org")
            .desired_width(width);
        let field = named(ui.add(field), LABEL);
        draft.refused &= !field.changed();
        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        let changed = draft.text.trim() != home;
        ui.add_enabled(changed, Button::new("Save")).clicked() || enter
    });
    if save {
        let page = named_address(&draft.text).map(String::from);
        if let Some(page) = page.or_else(|| draft.text.trim().is_empty().then(String::new)) {
            home.clone_from(&page);
            draft.text = page;
        } else {
            draft.refused = true;
        }
    }
    if draft.refused {
        ui.colored_label(
            ui.visuals().error_fg_color,
            "Not saved. Enter a web address, without a user name or password in it.",
        );
    } else if !home.is_empty() && named_address(home).is_none() {
        quiet(
            ui,
            "Ruca does not open this address, so new tabs are empty. Enter a web address, without a user name or password in it.",
        );
    }
    ui.data_mut(|d| {
        if draft.refused || draft.text != *home {
            d.insert_temp(id, draft);
        } else {
            d.remove::<Draft>(id);
        }
    });
}

#[cfg(test)]
mod tests;
