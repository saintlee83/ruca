//! Orca's Chat UI behavior settings, for what Ruca's chat does. The defaults are what the chat
//! did before each could be changed.
use super::PERMISSIONS;
use crate::controls;
use crate::settings::{quiet, row};
use eframe::egui;
use serde::{Deserialize, Serialize};

pub(crate) const PERMISSION: &str = "Permissions for new chats";
pub(crate) const QUEUE: &str = "Queue follow-ups";
pub(crate) const SCROLL: &str = "Scroll to latest when sending";
pub(crate) const MARK_NEW: &str = "Mark new messages";
pub(crate) const LINK_PREVIEWS: &str = "Link previews";
pub(crate) const OPENED_PULLS: &str = "Opened pull requests";
pub(crate) const MARKDOWN: &str = "Format Markdown as you type";
/// Orca's Show Continue in terminal button, by the name the button has here.
pub(crate) const CONTINUE: &str = "Show Continue in CLI button";
pub(crate) const CONTINUE_LIMITS: &str = "Resume chats when usage limits reset";
pub(crate) const COMPACT_IDLE: &str = "Compact idle Claude chats";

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
    /// Off, a message goes into the running turn when the agent can take one.
    pub queue_follow_ups: bool,
    pub scroll_on_send: bool,
    pub mark_new: bool,
    /// Orca's switch is for its previews of web pages and leaves GitHub cards on. GitHub cards are
    /// the only previews here, so it turns those off.
    pub link_previews: bool,
    pub opened_pulls: bool,
    pub markdown: bool,
    pub continue_button: bool,
    /// Both spend usage while nobody watches, so unlike in Orca they start off.
    pub continue_limits: bool,
    pub compact_idle: bool,
    /// Not a setting: when this Ruca started. What was queued before waits for the user.
    #[serde(skip)]
    pub since: u64,
}

impl Default for Behavior {
    fn default() -> Self {
        Self {
            permission: Permission::default(),
            queue_follow_ups: true,
            scroll_on_send: true,
            mark_new: true,
            link_previews: true,
            opened_pulls: true,
            markdown: true,
            continue_button: true,
            continue_limits: false,
            compact_idle: false,
            since: 0,
        }
    }
}

/// Orca's other words for `setting`, for the settings search.
pub(crate) fn matches(setting: &str, wanted: &str) -> bool {
    let aliases = match setting {
        PERMISSION => "new chats only permission mode ask for approval accept edits full access",
        QUEUE => "queue steer interrupt",
        SCROLL => "position follow the reply",
        MARK_NEW => "unread",
        LINK_PREVIEWS => "unfurl hover card github",
        OPENED_PULLS => "turn activity pr pull request card ci results checks",
        MARKDOWN => "markdown rich text",
        CONTINUE => "continue in terminal cli",
        CONTINUE_LIMITS => "auto-continue usage limit reset",
        super::shell_variables::LABEL => {
            "share shell variables with chats environment env login shell profile export path"
        }
        COMPACT_IDLE => "compaction prompt cache usage context",
        _ => "",
    };
    aliases.contains(wanted)
}

pub(crate) fn settings(ui: &mut egui::Ui, behavior: &mut Behavior) {
    row(ui, PERMISSION, "New chats only.", |ui| {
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
    for (on, label, about) in [
        (
            &mut behavior.continue_limits,
            CONTINUE_LIMITS,
            "When the limit resets at a known time, Ruca asks the agent to resume with the same models, including for subagents. You can cancel it in each chat. Chats whose limit reset in the last 24 hours resume too. Ruca has to be open.",
        ),
        (
            &mut behavior.compact_idle,
            COMPACT_IDLE,
            "When an open Claude chat over 200k tokens sits idle for most of an hour, compacts it before Claude’s prompt cache expires, so your next message costs far less of your usage. Compacting uses some of it too. Ruca has to be open.",
        ),
        (
            &mut behavior.queue_follow_ups,
            QUEUE,
            "Hold messages and images until the turn ends. Cmd/Ctrl+Enter reverses this for one message. With an empty box, it sends the first queued message now. Only Claude and Codex take messages while they work. With Gemini, OpenCode and Copilot, Cmd/Ctrl+Enter stops the agent and sends your message next.",
        ),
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
            &mut behavior.link_previews,
            LINK_PREVIEWS,
            "Hover to preview a GitHub pull request or issue. The site can see Ruca’s request.",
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
            quiet(ui, about);
        }
    }
}

#[cfg(test)]
mod tests;
