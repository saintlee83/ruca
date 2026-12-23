//! Orca's Chat UI behavior settings, for what Ruca's chat does. The defaults are what the chat
//! did before each could be changed.
use super::PERMISSIONS;
use crate::controls;
use eframe::egui::{self, RichText};
use serde::{Deserialize, Serialize};

pub(crate) const PERMISSION: &str = "Permissions for new chats";
pub(crate) const SCROLL: &str = "Scroll to latest when sending";
pub(crate) const MARK_NEW: &str = "Mark new messages";
pub(crate) const MARKDOWN: &str = "Format Markdown as you type";
/// Orca's Show Continue in terminal button, by the name the button has here.
pub(crate) const CONTINUE: &str = "Show Continue in CLI button";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Permission {
    AcceptEdits,
    #[default]
    FullAccess,
    /// Also what a mode this version does not know is read as: it grants the least.
    #[serde(other)]
    Ask,
}

impl Permission {
    const ALL: [Self; 3] = [Self::Ask, Self::AcceptEdits, Self::FullAccess];

    pub fn mode(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::AcceptEdits => "accept-edits",
            Self::FullAccess => "full-access",
        }
    }

    fn words(self) -> (&'static str, &'static str) {
        PERMISSIONS
            .iter()
            .find(|(mode, ..)| *mode == self.mode())
            .map_or(("", ""), |(_, label, about)| (label, about))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Behavior {
    pub permission: Permission,
    pub scroll_on_send: bool,
    pub mark_new: bool,
    pub markdown: bool,
    pub continue_button: bool,
}

impl Default for Behavior {
    fn default() -> Self {
        Self {
            permission: Permission::default(),
            scroll_on_send: true,
            mark_new: true,
            markdown: true,
            continue_button: true,
        }
    }
}

/// Orca's other words for `setting`, for the settings search.
pub(crate) fn matches(setting: &str, wanted: &str) -> bool {
    let aliases = match setting {
        PERMISSION => "new chats only permission mode ask for approval accept edits full access",
        SCROLL => "position follow the reply",
        MARK_NEW => "unread",
        MARKDOWN => "markdown rich text",
        CONTINUE => "continue in terminal cli",
        _ => "",
    };
    aliases.contains(wanted)
}

pub(crate) fn settings(ui: &mut egui::Ui, behavior: &mut Behavior) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(PERMISSION).size(14.0));
        egui::ComboBox::from_id_salt(PERMISSION)
            .selected_text(behavior.permission.words().0)
            .show_ui(ui, |ui| {
                for mode in Permission::ALL {
                    let (label, about) = mode.words();
                    ui.selectable_value(&mut behavior.permission, mode, label)
                        .on_hover_text(about);
                }
            });
    });
    ui.label(RichText::new("New chats only.").weak());
    for (on, label, about) in [
        (
            &mut behavior.scroll_on_send,
            SCROLL,
            "Follow the reply when you send a message, even if you’ve scrolled up.",
        ),
        (
            &mut behavior.mark_new,
            MARK_NEW,
            "Mark where new messages start when you return.",
        ),
        (
            &mut behavior.markdown,
            MARKDOWN,
            "Preview formatting in the message box. The agent receives your original Markdown.",
        ),
        (&mut behavior.continue_button, CONTINUE, ""),
    ] {
        controls::switch_row(ui, on, label);
        if !about.is_empty() {
            ui.label(RichText::new(about).weak());
        }
    }
}

#[cfg(test)]
mod tests;
