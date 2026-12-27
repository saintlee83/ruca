//! How files and pictures get into a composer: its two buttons, and drops from other apps.
//! A chat and a group's room share it.
use super::{
    Job, controls,
    documents::{Copies, Destination, Documents},
    egui,
    pictures::{self, Pictures},
};
use crate::{icons::Icon, picker};
use egui::{Context, Id, Ui};
use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};

pub(super) fn is_picture(path: &Path) -> bool {
    path.extension().is_some_and(|ext| {
        let mut types = pictures::TYPES.iter();
        types.any(|suffix| ext.eq_ignore_ascii_case(suffix))
    })
}

/// How long the window waits for the sizes. A folder on the network can keep them for long. In a
/// test the computer can be too busy to look in time.
const SIZES: Duration = Duration::from_millis(if cfg!(test) { 5_000 } else { 400 });

/// The pictures too large for a message. If that is not known in time none counts as one, and what
/// reads them for the message then says which are.
fn large(
    ctx: &Context,
    mut paths: Vec<PathBuf>,
    size: impl Fn(&Path) -> u64 + Send + 'static,
) -> Vec<PathBuf> {
    paths.retain(|path| is_picture(path));
    if paths.is_empty() {
        return paths;
    }
    let sizes = Job::start(ctx, move || {
        paths.retain(|path| size(path) > pictures::BYTES);
        Ok(paths)
    });
    let known = sizes.settle(SIZES).and_then(Result::ok);
    known.unwrap_or_default()
}

/// Pictures go beside the message, anything else becomes a file still to be reviewed. So does a
/// picture too large for that, where the chat can keep a copy of it.
pub(super) fn paths(
    ctx: &Context,
    to: Option<Destination<'_>>,
    paths: Vec<PathBuf>,
    pictures: &mut Pictures,
    documents: &mut Documents,
) -> io::Result<()> {
    let large = match to {
        Some(to) if to.copies != Copies::Nobody => {
            let size = |path: &Path| path.metadata().map_or(0, |file| file.len());
            large(ctx, paths.clone(), size)
        }
        _ => vec![],
    };
    let (images, others): (Vec<_>, Vec<_>) =
        (paths.into_iter()).partition(|path| is_picture(path) && !large.contains(path));
    if let Some(to) = to {
        documents.pick(to, others);
    }
    pictures.pick(ctx, images)
}

/// A drop belongs to the visible destination under the pointer, which is at `rect`.
pub(crate) fn dropped(ui: &Ui, rect: egui::Rect) -> Vec<PathBuf> {
    if !ui.rect_contains_pointer(rect) {
        return Vec::new();
    }
    ui.input(|i| {
        let files = i.raw.dropped_files.iter();
        files.filter_map(|file| file.path.clone()).collect()
    })
}

/// Attach images and, where files can go, Attach files. Tells what a finished choice came to.
pub(super) fn buttons(
    ui: &mut Ui,
    field: Id,
    to: Option<Destination<'_>>,
    editable: bool,
    images: bool,
    pictures: &mut Pictures,
    documents: &mut Documents,
) -> Option<io::Result<()>> {
    let mut chosen = None;
    let attachable = editable && images && pictures.room();
    let attach = ui
        .add_enabled_ui(attachable, |ui| {
            controls::small_icon_button(ui, Icon::Plus, "Attach images")
        })
        .inner;
    if let Some(picked) = picker::images(&attach, field, pictures::TYPES)
        && attachable
    {
        chosen = Some(paths(ui.ctx(), to, picked, pictures, documents));
    }
    if let Some(to) = to {
        let button = ui
            .add_enabled_ui(editable, |ui| {
                controls::small_icon_button(ui, Icon::named("Paperclip"), "Attach files")
            })
            .inner;
        if let Some(picked) = picker::files(&button, field.with(to.id))
            && editable
        {
            chosen = Some(paths(ui.ctx(), Some(to), picked, pictures, documents));
        }
    }
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Instant};

    #[test]
    fn a_folder_that_does_not_answer_does_not_hold_the_window() {
        let ctx = Context::default();
        let paths = |names: &[&str]| names.iter().map(PathBuf::from).collect::<Vec<_>>();
        let all = paths(&["a.png", "large.png", "large.log"]);
        let size = |path: &Path| match path.starts_with("large.png") {
            true => pictures::BYTES + 1,
            false => pictures::BYTES,
        };
        assert_eq!(large(&ctx, all.clone(), size), paths(&["large.png"]));

        let (answer, asked) = mpsc::channel::<()>();
        let began = Instant::now();
        let known = large(&ctx, all, move |_| {
            let _ = asked.recv();
            u64::MAX
        });
        assert!(known.is_empty());
        assert!(began.elapsed() < Duration::from_secs(20));
        drop(answer);
    }
}
