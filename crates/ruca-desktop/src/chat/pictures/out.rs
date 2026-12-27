//! Takes a picture out of a chat: to the clipboard, or into a file that the user names. What is
//! under way belongs to the window, so that it ends also when the chat is left meanwhile.

use super::{File, Job, Load, Ready, controls, data};
use crate::{icons::Icon, image_decode::decode, picker, toast};
use eframe::egui::{ColorImage, Context, Id, Response, Ui};
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum What {
    Copy,
    Save,
}

impl What {
    pub const ALL: [(Self, Icon, &str); 2] = [
        (Self::Copy, Icon::Copy, "Copy Image"),
        (Self::Save, Icon::Download, "Save Image As…"),
    ];
}

enum Done {
    Copy(ColorImage),
    /// Read, to ask where it goes.
    Read(File),
    Saved(PathBuf),
}

type Works = Vec<(What, Arc<Mutex<Job<Done>>>)>;

fn works<R>(ctx: &Context, change: impl FnOnce(&mut Works) -> R) -> R {
    ctx.data_mut(|d| change(d.get_temp_mut_or_default(Id::new("chat-pictures-out"))))
}

fn run(ctx: &Context, what: What, work: impl FnOnce() -> io::Result<Done> + Send + 'static) {
    let job = Arc::new(Mutex::new(Job::start(ctx, work)));
    works(ctx, |works| {
        // The picture copied last is the one on the clipboard, however long the others take.
        works.retain(|(other, _)| what != What::Copy || *other != What::Copy);
        works.push((what, job));
    });
}

/// Copies or saves what `picture` reads, away from the frame loop.
pub(super) fn start(
    ctx: &Context,
    what: What,
    picture: impl FnOnce() -> io::Result<File> + Send + 'static,
) {
    run(ctx, what, move || {
        let file = picture()?;
        if what == What::Save {
            return Ok(Done::Read(file));
        }
        let pixels = decode(&file.bytes)?.into_rgba8();
        let size = [pixels.width() as usize, pixels.height() as usize];
        // The clipboard wants the colors as they are, not multiplied with their alpha as egui
        // keeps them: they pass through egui untouched if it takes them for such.
        Ok(Done::Copy(ColorImage::from_rgba_premultiplied(
            size, &pixels,
        )))
    });
}

/// The context menu of a picture that `picture` can read.
pub(super) fn menu<F: FnOnce() -> io::Result<File> + Send + 'static>(
    response: &Response,
    picture: impl FnOnce() -> F,
) {
    response.context_menu(|ui| {
        for (what, icon, label) in What::ALL {
            if controls::menu_item(ui, icon, label).clicked() {
                ui.close();
                return start(ui.ctx(), what, picture());
            }
        }
    });
}

/// The same for one that is shown from the bytes that are to go out.
pub(super) fn held(response: &Response, picture: &Load<Ready>) {
    if let Load::Ready(ready) = picture {
        menu(response, || {
            let file = ready.file.clone();
            move || Ok(file)
        });
    }
}

/// The viewer's buttons.
pub(super) fn buttons(ui: &mut Ui, picture: &Load<Ready>) {
    for (what, icon, label) in What::ALL {
        if controls::small_icon_button(ui, icon, label).clicked()
            && let Load::Ready(ready) = picture
        {
            let file = ready.file.clone();
            start(ui.ctx(), what, move || Ok(file));
        }
    }
}

/// A name for the picture and the endings it can have: by what it is, whatever it was called.
fn named(file: &File) -> io::Result<(String, &'static [&'static str])> {
    let kind = image::guess_format(&file.bytes).map_err(io::Error::other)?;
    let endings = kind.extensions_str();
    // Signs that no name can have on one system or another, and a dot that would hide the file.
    let name = (file.name).replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], " ");
    let name = name.trim_start_matches(['.', ' ']);
    Ok((data::name(name, &format!(".{}", endings[0])), endings))
}

/// Writes a picture to the file that the user named, and agreed to replace.
pub(crate) fn save(ctx: &Context, bytes: Arc<[u8]>, to: PathBuf) {
    run(ctx, What::Save, move || {
        write(&to, &bytes)
            .map_err(|e| io::Error::other(format!("{} could not be written: {e}", to.display())))?;
        Ok(Done::Saved(to))
    });
}

fn write(to: &Path, bytes: &[u8]) -> io::Result<()> {
    let folder = to
        .parent()
        .ok_or_else(|| io::Error::other("Choose a file name."))?;
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut new = tempfile::Builder::new();
    // A file of the user's own, not a private one.
    #[cfg(unix)]
    new.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o666));
    let mut partial = new.tempfile_in(folder)?;
    partial.write_all(bytes)?;
    partial.as_file().sync_all()?;
    // It takes the place of what is there. Of a link too: nothing is written through one.
    partial.persist(to)?;
    Ok(())
}

/// Carries out what has been read, and says how it went. Called once a frame by the window.
pub(crate) fn poll(ctx: &Context) {
    let mut done = vec![];
    works(ctx, |works| {
        works.retain(|(what, job)| {
            let result = job.lock().unwrap().poll();
            let waits = result.is_none();
            done.extend(result.map(|result| (*what, result)));
            waits
        });
    });
    for (what, result) in done {
        let ended = result.and_then(|done| {
            match done {
                Done::Copy(image) => {
                    ctx.copy_image(image);
                    toast::info(ctx, "Image copied");
                }
                Done::Read(file) => {
                    let (name, endings) = named(&file)?;
                    if !picker::picture(ctx, name, endings, file.bytes) {
                        return Err(io::Error::other("Another file dialog is open."));
                    }
                }
                Done::Saved(to) => toast::info(ctx, format!("Saved to {}", to.display())),
            }
            Ok(())
        });
        if let Err(e) = ended {
            let what = match what {
                What::Copy => "copy",
                What::Save => "save",
            };
            toast::warning(ctx, format!("Couldn't {what} image. {e}"));
        }
    }
}

#[cfg(test)]
mod tests;
