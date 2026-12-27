//! How files and pictures get into a composer: its two buttons, and drops from other apps.
//! A chat and a group's room share it.
use super::{
    controls,
    documents::{Copies, Destination, Documents},
    egui,
    pictures::{self, Pictures},
};
use crate::{icons::Icon, picker};
use egui::{Context, Id, Ui};
use std::{
    io,
    path::{Path, PathBuf},
};

pub(super) fn is_picture(path: &Path) -> bool {
    path.extension().is_some_and(|ext| {
        let mut types = pictures::TYPES.iter();
        types.any(|suffix| ext.eq_ignore_ascii_case(suffix))
    })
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
    let (images, others): (Vec<_>, Vec<_>) = paths.into_iter().partition(|path| {
        is_picture(path)
            && !(to.is_some_and(|to| to.copies != Copies::Nobody)
                && path
                    .metadata()
                    .is_ok_and(|file| file.len() > pictures::BYTES))
    });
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
