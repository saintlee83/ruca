//! A per-message alternative for Gemini, which has no per-process skill roots.
//! Selecting a row first shows the exact text. Only a second click can put it
//! into the draft and no review action sends a message.
use super::{
    Chat, Here, Id, Path, PathBuf, Provider, Range, RichText, Ui, Uuid, composer, controls, egui,
};
use crate::{chat::hidden, job::Job};
use std::io;

const LIMIT: usize = 32 * 1024;

fn instructions(file: &Path) -> io::Result<String> {
    let changed = || io::Error::other("This skill moved. Choose it again.");
    if file.canonicalize()? != file || file.file_name() != Some("SKILL.md".as_ref()) {
        return Err(changed());
    }
    let folder = file.parent().ok_or_else(changed)?;
    let skill = ruca_workspace::skill_copy::read(folder)?;
    let doc = skill.doc();
    if doc.len() > LIMIT {
        return Err(io::Error::other("Choose a SKILL.md of up to 32 KiB."));
    }
    let text = std::str::from_utf8(doc)
        .map_err(io::Error::other)?
        .replace("\r\n", "\n");
    let text = text
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n");
    let text = text.trim();
    if text.is_empty()
        || hidden::strip(text, None, None).1.is_some()
        || ruca_workspace::redact::shown(text) != text
    {
        return Err(io::Error::other(
            "These instructions are empty or may contain a secret or hidden characters. Check SKILL.md first.",
        ));
    }
    // A bare @ inside a document would ask Gemini to read an unrelated file.
    Ok(format!(
        "Use these skill instructions for this message.\n\n{}\n\n",
        text.replace('@', "\\@")
    ))
}

pub(super) struct Review {
    chat: Option<Uuid>,
    bot: Option<Uuid>,
    draft: String,
    at: Range<usize>,
    name: String,
    loading: Job<String>,
    pub(super) body: Option<io::Result<String>>,
}

impl Review {
    pub(super) fn start(
        chat: &Chat,
        ui: &Ui,
        at: Range<usize>,
        name: String,
        file: PathBuf,
    ) -> Self {
        ui.ctx().request_repaint();
        Self {
            chat: chat.current,
            bot: chat.bot,
            draft: chat.prompt.clone(),
            at,
            name,
            loading: Job::start(ui.ctx(), move || instructions(&file)),
            body: None,
        }
    }

    pub(super) fn show(mut self, chat: &mut Chat, ui: &Ui, field: Id, here: &Here) -> bool {
        if (chat.current, chat.bot) != (self.chat, self.bot)
            || !here.editable
            || here.agent != Provider::Gemini
            || self.draft != chat.prompt
        {
            return false;
        }
        if self.body.is_none() {
            self.body = self.loading.poll();
        }
        let mut close = false;
        let mut insert = false;
        let modal = egui::Modal::new(field.with("review-bot-skill"))
            .frame(controls::dialog_frame(ui.ctx()))
            .show(ui.ctx(), |ui| {
                controls::dialog_width(ui, 460.);
                ui.label(RichText::new(format!("Review {}", self.name)).strong());
                ui.weak("This inserts the text below into this draft. You can edit it before sending. It includes no scripts or other files. Gemini may retain it in this conversation.");
                match self.body.as_ref() {
                    None => { crate::motion::spinner(ui); }
                    Some(Err(error)) => { ui.label(error.to_string()); }
                    Some(Ok(text)) => {
                        egui::ScrollArea::vertical().max_height(260.).show(ui, |ui| {
                            ui.add(egui::Label::new(RichText::new(text).monospace()).wrap());
                        });
                        insert = ui.button("Insert into this draft").clicked();
                    }
                }
                close = controls::ghost_button(ui, true, "Cancel").clicked();
            });
        if insert && let Some(Ok(text)) = &self.body {
            composer::replace(ui, field, &mut chat.prompt, self.at, text);
            chat.commands.skill = None;
            chat.picker.quiet = Some(chat.prompt.clone());
            composer::keep_focus(ui, field);
        } else if !close && !modal.should_close() {
            chat.picker.review = Some(self);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_bounded_instructions_are_offered_and_mentions_are_escaped() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let file = root.path().canonicalize()?.join("SKILL.md");
        std::fs::write(root.path().join("helper.py"), "extra content")?;
        std::fs::write(&file, "Read @local-file")?;
        let ready = instructions(&file)?;
        assert!(ready.contains("Read \\@local-file") && !ready.contains("extra content"));
        std::fs::write(&file, "x".repeat(LIMIT + 1))?;
        assert!(instructions(&file).is_err());
        std::fs::write(&file, "hello\u{202e}hidden")?;
        assert!(instructions(&file).is_err());
        Ok(())
    }
}
