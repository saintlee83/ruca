//! Pictures in a GitHub comment or description. One at a time goes to the repository of its
//! draft, and its Markdown is then added to the end of that draft only.

use crate::{
    chat::pasted_picture,
    controls,
    icons::Icon,
    job::Job,
    picker,
    terminal::image_paste::{self, Pasted},
    theme,
};
use eframe::egui::{Id, Ui};
use ruca_workspace::accounts::Access;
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
    /// The only account that may upload. None for the one selected for the project.
    pub account: Option<Box<Access>>,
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
            crate::motion::spinner(ui);
            ui.weak("Uploading image…");
        }
        if !idle {
            return;
        }
        let pasted = || match image_paste::pasted(ui, field?, draft, one_picture)? {
            Pasted::Picture(read) => Some(Picture::Pasted(read)),
            Pasted::Files(files) => files.into_iter().next().map(Picture::File),
        };
        let Some(picture) = chosen.map(Picture::File).or_else(pasted) else {
            return;
        };
        self.problem = None;
        let (path, repo, account) = (path.to_owned(), repo.to_owned(), self.account.clone());
        #[cfg(test)]
        let github = tests::github(ui.ctx());
        self.sending = Some(Job::start(ui.ctx(), move || {
            upload(
                &path,
                &repo,
                account.as_deref(),
                picture,
                #[cfg(test)]
                github,
            )
        }));
    }
}

/// A comment takes one picture at a time. The names of any other files are pasted as text.
fn one_picture(files: &[PathBuf]) -> bool {
    let kind = files.first().and_then(|file| file.extension());
    files.len() == 1 && kind.is_some_and(|kind| TYPES.iter().any(|t| kind.eq_ignore_ascii_case(t)))
}

/// Returns the Markdown of the picture once GitHub has it.
fn upload(
    path: &Path,
    repo: &str,
    account: Option<&Access>,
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
        let _ = (path, account, file);
        github(repo, &name, bytes.len())
    };
    #[cfg(not(test))]
    let sent = {
        use ruca_workspace::github::{attachments, work_items::Source};
        // The repository of the draft, also when the project's remote was changed meanwhile.
        let source = Source::Repository(repo);
        match file {
            Some(file) => attachments::upload(path, source, account, &file),
            None => attachments::upload_bytes(path, source, account, &name, bytes),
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
