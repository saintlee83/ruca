//! Pictures in a GitHub comment or description. One at a time goes to the repository of its
//! draft, and its Markdown is then added to the end of that draft only.

use crate::{
    chat::pasted_picture, controls, icons::Icon, job::Job, picker, terminal::image_paste, theme,
};
use eframe::egui::{Event, Id, Ui};
use std::{
    io,
    path::{Path, PathBuf},
};

#[cfg(test)]
pub(crate) mod tests;

const TYPES: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "svg"];

enum Picture {
    File(PathBuf),
    Pasted(image_paste::Reader),
}

#[derive(Default)]
pub(crate) struct Images {
    sending: Option<Job<String>>,
    problem: Option<String>,
}

impl Images {
    pub fn sending(&self) -> bool {
        self.sending.is_some()
    }

    pub fn problem(&self, ui: &mut Ui) {
        if let Some(problem) = &self.problem {
            ui.colored_label(theme::palette(ui.ctx()).destructive, problem);
        }
    }

    /// The button that adds a picture to `text`. One can also be pasted into the text field
    /// `field`. `draft` is an ID that no other draft has.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        text: &mut String,
        path: &Path,
        repo: &str,
        (draft, field): (Id, Option<Id>),
        enabled: bool,
    ) {
        if let Some(result) = self.sending.as_ref().and_then(Job::poll) {
            self.sending = None;
            match result {
                Ok(image) => {
                    if !text.is_empty() && !text.ends_with('\n') {
                        text.push('\n');
                    }
                    text.push_str(&image);
                    text.push('\n');
                }
                Err(error) => self.problem = Some(format!("The image was not attached. {error}")),
            }
            ui.ctx().request_repaint();
        }
        let idle = enabled && self.sending.is_none();
        let button = ui.add_enabled_ui(idle, |ui| {
            controls::small_icon_button(ui, Icon::named("Image"), "Attach image")
        });
        let salt = ("github-image", draft);
        let filter = Some(("Images", TYPES));
        let chosen = picker::file(ui.ctx(), salt, button.inner.clicked(), filter);
        if self.sending() {
            ui.spinner();
            ui.weak("Uploading image…");
        }
        if !idle {
            return;
        }
        let pasted = || pasted(ui, field?, draft).map(Picture::Pasted);
        let Some(picture) = chosen.map(Picture::File).or_else(pasted) else {
            return;
        };
        self.problem = None;
        let (path, repo) = (path.to_owned(), repo.to_owned());
        #[cfg(test)]
        let github = tests::github(ui.ctx());
        self.sending = Some(Job::start(ui.ctx(), move || {
            upload(
                &path,
                &repo,
                picture,
                #[cfg(test)]
                github,
            )
        }));
    }
}

/// The picture that a paste into the focused `field` stands for.
fn pasted(ui: &Ui, field: Id, draft: Id) -> Option<image_paste::Reader> {
    if !ui.memory(|m| m.has_focus(field)) {
        return None;
    }
    image_paste::arm_chat(ui.ctx(), field, draft);
    // A clipboard that holds a picture and no text arrives as an empty paste.
    let empty = |event: &Event| matches!(event, Event::Paste(text) if text.is_empty());
    if !ui.input(|i| i.events.iter().any(empty)) {
        return None;
    }
    match image_paste::chat_request(ui.ctx(), field, draft)?() {
        Ok(Some(read)) => Some(read),
        Ok(None) => Some(Box::new(|| {
            Err(io::Error::other(
                "The clipboard changed. Paste the image again.",
            ))
        })),
        Err(error) => Some(Box::new(move || Err(error))),
    }
}

/// Returns the Markdown of the picture once GitHub has it.
fn upload(
    path: &Path,
    repo: &str,
    picture: Picture,
    #[cfg(test)] github: tests::Fake,
) -> io::Result<String> {
    let (name, file, bytes) = match picture {
        Picture::File(file) => {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            (name.into_owned(), Some(file), vec![])
        }
        Picture::Pasted(read) => {
            let (name, bytes) = pasted_picture(read()?)?;
            (name, None, bytes)
        }
    };
    #[cfg(test)]
    let sent = {
        let _ = (path, file);
        github(repo, &name, bytes.len())
    };
    #[cfg(not(test))]
    let sent = {
        use ruca_workspace::github::{attachments, work_items::Source};
        // The repository of the draft, also when the project's remote was changed meanwhile.
        let source = Source::Repository(repo);
        match file {
            Some(file) => attachments::upload(path, source, &file),
            None => attachments::upload_bytes(path, source, &name, bytes),
        }
    };
    let sent = sent?;
    let url = sent["url"].as_str();
    let url = url.ok_or_else(|| io::Error::other("GitHub did not name the image."))?;
    Ok(markdown(&name, url))
}

/// The name of a file must not end the image's text or start other Markdown.
fn markdown(name: &str, url: &str) -> String {
    let name = name.replace(['[', ']', '\\', '`', '<', '>'], " ");
    format!("![{}]({url})", name.trim())
}
