use super::{egui, inspect::Action};
use ruca_sessions::{Uuid, desktop::browser::address};
use std::mem;

#[derive(Default)]
pub(super) enum Form {
    #[default]
    None,
    Bot(String),
    Plugin {
        plugin: String,
        panel: String,
    },
    Browser(Proposal),
}

#[derive(Default)]
pub(super) struct Proposal {
    worktree: String,
    url: String,
    blank: bool,
    review: bool,
}

#[derive(Default)]
pub(super) enum Edit {
    #[default]
    None,
    Changed,
    Request(Action),
}

fn field(ui: &mut egui::Ui, name: &str, text: &mut String, hint: &str) -> bool {
    let label = ui.label(name);
    ui.add(
        egui::TextEdit::singleline(text)
            .id_salt(name)
            .hint_text(hint)
            .desired_width(f32::INFINITY),
    )
    .labelled_by(label.id)
    .changed()
}

impl Form {
    pub(super) fn for_worktree(path: &str) -> Self {
        Self::Browser(Proposal {
            worktree: path.to_owned(),
            ..Proposal::default()
        })
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, busy: bool, host: Option<&str>) -> Edit {
        let mut edited = false;
        match self {
            Self::None => return Edit::None,
            Self::Bot(bot) => {
                ui.heading("Bot memory");
                ui.weak("See whether nightly tidy-up is on and what changed last time.");
                edited = field(ui, "Bot ID", bot, "Bot UUID on the host");
                let id = Uuid::parse_str(bot).ok().filter(|id| !id.is_nil());
                if ui
                    .add_enabled(
                        !busy && id.is_some(),
                        egui::Button::new("Check memory status"),
                    )
                    .clicked()
                    && let Some(id) = id
                {
                    return Edit::Request(Action::Tidy(id));
                }
                if !bot.is_empty() && id.is_none() {
                    ui.weak("Enter the complete bot UUID.");
                }
            }
            Self::Plugin { plugin, panel } => {
                ui.heading("Shared plugin panel");
                ui.weak(
                    "Ask the host owner for both IDs. Only the approved static content is shown.",
                );
                edited |= field(ui, "Plugin ID", plugin, "sample.tools");
                edited |= field(ui, "Panel ID", panel, "review");
                let valid = ruca_plugins::panels::valid_request(plugin, panel);
                if ui
                    .add_enabled(!busy && valid, egui::Button::new("Read panel"))
                    .clicked()
                    && valid
                {
                    return Edit::Request(Action::Panel {
                        plugin: plugin.clone(),
                        panel: panel.clone(),
                    });
                }
                if !valid && !plugin.is_empty() && !panel.is_empty() {
                    ui.weak("Check both IDs. Use the panel ID, not its title.");
                }
            }
            Self::Browser(form) => return form.show(ui, host),
        }
        if edited { Edit::Changed } else { Edit::None }
    }
}

fn valid_folder(name: &str) -> bool {
    // The host can run a different OS. Let it check the actual approved directory.
    let absolute = name.starts_with('/')
        || name.starts_with(r"\\")
        || matches!(name.as_bytes(), [letter, b':', b'/' | b'\\', ..] if letter.is_ascii_alphabetic());
    absolute
        && name.len() <= ruca_remote::WORKTREE_PATH_BYTES
        && !name.chars().any(char::is_control)
        && ruca_workspace::redact::shown(name) == name
}

impl Proposal {
    fn target(&self) -> Result<Option<String>, &'static str> {
        if !valid_folder(&self.worktree) {
            return Err("Enter the full workspace path on the host.");
        }
        if self.blank {
            Ok(None)
        } else {
            Ok(Some(address(&self.url)?.to_string()))
        }
    }

    fn show(&mut self, ui: &mut egui::Ui, host: Option<&str>) -> Edit {
        ui.heading("Ask the host to open a tab");
        ui.weak("The host owner must approve this request. You cannot read the page.");
        if self.review {
            let Ok(target) = self.target() else {
                self.review = false;
                return Edit::Changed;
            };
            ui.strong("Workspace on the host");
            ui.add(
                egui::Label::new(
                    egui::RichText::new(self.worktree.escape_debug().to_string()).monospace(),
                )
                .wrap(),
            );
            if let Some(url) = target.as_ref() {
                ui.strong("Exact address to send");
                ui.add(egui::Label::new(egui::RichText::new(url).monospace()).wrap());
            } else {
                ui.strong("Blank tab");
            }
            if ui.button("Edit request").clicked() {
                self.review = false;
                return Edit::Changed;
            }
            let Some(host) = host else {
                ui.weak("Check the host before sending this request.");
                return Edit::None;
            };
            ui.strong(format!("Send to {host}"));
            // A keyboard event in an address field never submits anything.
            let send = ui
                .push_id("confirm-proposal", |ui| ui.button("Send request"))
                .inner;
            if send.clicked_by(egui::PointerButton::Primary) {
                let worktree = mem::take(&mut self.worktree);
                return Edit::Request(Action::Propose {
                    worktree,
                    url: target,
                });
            }
            return Edit::None;
        }
        let mut edited = field(
            ui,
            "Workspace on the host",
            &mut self.worktree,
            "Absolute path shown under Worktrees",
        );
        if ui
            .checkbox(&mut self.blank, "Request a blank tab")
            .changed()
        {
            self.url.clear();
            edited = true;
        }
        if !self.blank {
            edited |= field(
                ui,
                "HTTPS address",
                &mut self.url,
                "https://example.org/docs",
            );
            ui.weak("The address goes to the host. Leave out private information.");
        }
        let checked = self.target();
        if ui
            .add_enabled(checked.is_ok(), egui::Button::new("Review request"))
            .clicked()
            && checked.is_ok()
        {
            self.review = true;
            return Edit::Changed;
        }
        if !self.worktree.is_empty()
            && (!self.url.is_empty() || self.blank || !valid_folder(&self.worktree))
            && let Err(error) = checked
        {
            ui.weak(error);
        }
        if edited { Edit::Changed } else { Edit::None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_workspace_and_address_are_checked_before_a_tab_can_be_proposed() {
        for path in [
            "",
            ".",
            "project",
            "/demo\nnext",
            "/test\u{202e}hidden",
            "/name ",
        ] {
            assert!(!valid_folder(path), "{path:?}");
        }
        for path in ["/work/기능", r"D:\local data\branch", "C:/home/project"] {
            assert!(valid_folder(path), "{path:?}");
        }
        let mut request = Proposal {
            worktree: "/work".into(),
            ..Default::default()
        };
        for url in [
            "",
            "http://example.invalid",
            "https://user@example.invalid",
            "file:///work/file",
            "https://ruca-file.workspace/path",
        ] {
            request.url = url.to_owned();
            assert!(request.target().is_err());
        }
        request.blank = true;
        assert!(request.target().unwrap().is_none());
    }
}
