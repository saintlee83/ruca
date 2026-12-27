//! Orca's issue command: what a project runs, beside the agent, in a new workspace that is made
//! from an issue. Only the issue's address and number go into it, never its title or text, which
//! anybody can write.
use super::{Source, setup::ask_row, theme};
use crate::{SetupChoice, egui};
use ruca_workspace::references::Reference;

const PLACES: [&str; 2] = ["{{artifact_url}}", "{{issue}}"];

/// The command for an issue. None if the address could mean something to a shell, whatever quotes
/// the template has around it.
fn filled(template: &str, issue: &Reference) -> Option<String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || ":/._-".contains(c);
    let [address, number] = PLACES;
    if template.contains(address) && !issue.url.chars().all(plain) {
        return None;
    }
    let command = template.replace(address, &issue.url);
    Some(command.replace(number, &issue.number.to_string()))
}

impl Source {
    /// The GitHub or GitLab issue the workspace is made from and linked to.
    fn issue(&self) -> Option<Reference> {
        let task = self.task.as_ref().filter(|_| !self.skip_link)?;
        let issue = Reference::parse(&task.url).ok()?;
        let host = matches!(&*issue.provider, "github" | "gitlab");
        (host && issue.kind == "issue" && issue.number > 0).then_some(issue)
    }

    /// The project's issue command, if the workspace is made from an issue.
    pub(crate) fn issue_choice(&mut self) -> Option<&mut SetupChoice> {
        self.issue()?;
        self.issue_command.as_mut()
    }

    /// The command to run in the new workspace, once it was agreed to.
    pub(crate) fn issue_line(&self) -> Option<String> {
        let choice = self.issue_command.as_ref().filter(|choice| choice.run)?;
        filled(&choice.script, &self.issue()?)
    }

    pub(crate) fn issue_rows(&mut self, ui: &mut egui::Ui) {
        let Some(issue) = self.issue() else {
            return;
        };
        let Some(choice) = &mut self.issue_command else {
            return;
        };
        if filled(&choice.script, &issue).is_none() {
            let p = theme::palette(ui.ctx());
            ui.colored_label(
                p.status_warning,
                "The project's issue command does not run: this issue's address has characters that a shell could take for more than text.",
            );
            return;
        }
        ask_row(ui, "Run issue command", "issue-command", choice);
        if choice.run {
            ui.checkbox(&mut choice.trust, "Always trust this command")
                .on_hover_text("Trust this exact issue command for future workspaces.");
        }
    }
}

#[cfg(all(test, unix))]
mod tests;
