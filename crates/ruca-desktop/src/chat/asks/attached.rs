//! Files and pictures on the answer to a question, as in Orca. No agent takes a file back, so the
//! chat keeps a copy, as with a message, and the answer says where that is.
use super::super::{attach, controls, documents::Copy, egui, pictures};
use crate::{icons::Icon, job::Job, terminal::image_paste};
use egui::{Context, Id, Label, RichText, TextureHandle, Ui, vec2};
use pictures::Load;
use ruca_sessions::{
    Store, Uuid,
    chat::{
        Chats,
        asks::{Answer, MAX_FILES, Picked},
        files,
    },
};
use std::{io, mem, path::PathBuf};

struct Ready {
    copy: Copy,
    thumb: Option<TextureHandle>,
}

struct Item {
    /// Where it was chosen. The same file is attached once.
    path: Option<PathBuf>,
    name: String,
    load: Load<Ready>,
    /// Not in view yet. One that cannot go holds up the answer, so it must not hide.
    fresh: bool,
}

/// What is attached to one answer.
#[derive(Default)]
pub(in crate::chat) struct Files {
    items: Vec<Item>,
    preview: Option<pictures::media::text::Preview>,
    full: bool,
}

fn picture(ctx: &Context, file: pictures::File) -> io::Result<Ready> {
    Ok(Ready {
        thumb: Some(file.preview(ctx)?.1),
        copy: Copy::held(file),
    })
}

/// A picture is read, for its preview and because agents open few kinds of them. Of any other file
/// only the size is looked at; it is read as the answer is sent.
fn load(ctx: &Context, sessions: &Store, path: PathBuf) -> io::Result<Ready> {
    let small = |path: &PathBuf| path.metadata().is_ok_and(|f| f.len() <= pictures::BYTES);
    if attach::is_picture(&path)
        && small(&path)
        && let Ok(ready) = pictures::File::pick(&path).and_then(|file| picture(ctx, file))
    {
        return Ok(ready);
    }
    Ok(Ready {
        copy: Copy::chosen(path, sessions.chats()?.attachment_room()?)?,
        thumb: None,
    })
}

impl Files {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Whether all of them can go.
    pub fn ready(&self) -> bool {
        let ready = |item: &Item| matches!(item.load, Load::Ready(_));
        self.items.iter().all(ready)
    }

    pub fn loading(&self) -> bool {
        let loading = |item: &Item| matches!(item.load, Load::Reading(_));
        self.items.iter().any(loading)
    }

    pub fn copies(&self) -> Vec<Copy> {
        let ready = self.items.iter().filter_map(|item| match &item.load {
            Load::Ready(ready) => Some(ready.copy.clone()),
            _ => None,
        });
        ready.collect()
    }

    /// Takes those out that there is `room` for, and drops those that cannot go. The rest stays.
    pub fn take(&mut self, room: usize) -> Vec<Copy> {
        let mut taken = vec![];
        self.items.retain(|item| match &item.load {
            Load::Ready(ready) if taken.len() < room => {
                taken.push(ready.copy.clone());
                false
            }
            load => matches!(load, Load::Ready(_)),
        });
        taken
    }

    pub fn poll(&mut self) {
        self.items.iter_mut().for_each(|item| item.load.poll());
    }

    pub fn append(&mut self, mut other: Self) {
        self.items.append(&mut other.items);
    }

    /// Starts to `read` a file only if there is room for it.
    fn put(&mut self, path: Option<PathBuf>, name: String, read: impl FnOnce() -> Job<Ready>) {
        if let Some(same) = (self.items.iter_mut()).find(|item| path.is_some() && item.path == path)
        {
            // It can have changed since.
            (same.load, same.fresh) = (Load::Reading(read()), true);
        } else if self.items.len() < MAX_FILES {
            self.items.push(Item {
                path,
                name,
                load: Load::Reading(read()),
                fresh: true,
            });
        } else {
            self.full = true;
        }
    }

    pub fn add(&mut self, ctx: &Context, sessions: &Store, paths: Vec<PathBuf>) {
        self.full = false;
        for path in paths {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let (draw, sessions, from) = (ctx.clone(), sessions.clone(), path.clone());
            let read = || Job::start(ctx, move || load(&draw, &sessions, from));
            self.put(Some(path.clone()), name.into_owned(), read);
        }
    }

    /// Takes the copied files or the picture of a paste into `field`, and waits for the next.
    pub fn paste(&mut self, ui: &Ui, sessions: &Store, field: Id) {
        let ctx = ui.ctx();
        if !ui.memory(|m| m.has_focus(field)) {
            return;
        }
        if let Some(files) = image_paste::pasted_files(ctx, field, Some(field)) {
            self.add(ctx, sessions, files);
        } else if let Some(Some(request)) = pictures::pasted(ui, field, field)
            && let Some(read) = pictures::reader(ctx, request)
        {
            self.full = false;
            let draw = ctx.clone();
            let load = move || {
                let (name, bytes) = pictures::pasted_picture(read()?)?;
                picture(&draw, pictures::File::saved(name, bytes))
            };
            self.put(None, "Pasted image".to_owned(), || Job::start(ctx, load));
        }
        image_paste::arm_chat(ctx, field, field, |_| true);
    }

    /// The list, with a way to take each off. True once one was.
    pub fn show(&mut self, ui: &mut Ui, most: f32) -> bool {
        self.choices(ui, most, "the answer")
    }

    /// A preview is read-only. What goes to the recipient is still read and
    /// checked again when the owner saves or sends.
    pub fn choices(&mut self, ui: &mut Ui, most: f32, destination: &str) -> bool {
        if self.full {
            ui.colored_label(
                ui.visuals().error_fg_color,
                if destination == "the answer" {
                    format!("An answer takes up to {MAX_FILES} files.")
                } else {
                    format!("Choose up to {MAX_FILES} files.")
                },
            );
        }
        if self.is_empty() {
            return false;
        }
        self.poll();
        let mut remove = None;
        super::scroll(ui, "attached", most, |ui| {
            for (index, item) in self.items.iter_mut().enumerate() {
                let row = ui.push_id(index, |ui| {
                    ui.horizontal(|ui| item.row(ui, destination, &mut self.preview))
                        .inner
                });
                if mem::take(&mut item.fresh) {
                    row.response.scroll_to_me(None);
                }
                if row.inner {
                    remove = Some(index);
                }
            }
        });
        if self
            .preview
            .as_mut()
            .is_some_and(|preview| preview.show(ui, None, None))
        {
            self.preview = None;
        }
        if let Some(index) = remove {
            self.items.remove(index);
            self.full = false;
        }
        remove.is_some()
    }
}

impl Item {
    fn row(
        &self,
        ui: &mut Ui,
        destination: &str,
        preview: &mut Option<pictures::media::text::Preview>,
    ) -> bool {
        let name = match &self.load {
            Load::Ready(ready) => ready.copy.name(),
            _ => &self.name,
        };
        let off = controls::small_icon_button(
            ui,
            Icon::Close,
            &format!("Remove {name} from {destination}"),
        );
        if off.gained_focus() {
            off.scroll_to_me(None);
        }
        match &self.load {
            Load::Reading(_) => {
                crate::motion::spinner(ui);
                ui.add(Label::new(RichText::new(name).small()).truncate());
            }
            Load::Ready(ready) => {
                let mut show = false;
                if let Some(thumb) = &ready.thumb {
                    let image = egui::Image::new(thumb).fit_to_exact_size(vec2(36., 28.));
                    show = ui
                        .add(image.sense(egui::Sense::click()))
                        .on_hover_text("Open preview")
                        .clicked();
                }
                let label = format!("{name} · {}", files::size(ready.copy.size()));
                let chip = Label::new(RichText::new(&label).small())
                    .truncate()
                    .sense(egui::Sense::click());
                if ui
                    .add(chip)
                    .on_hover_text(format!("{label}\nOpen preview"))
                    .clicked()
                    || show
                {
                    let copy = ready.copy.clone();
                    *preview = Some(pictures::media::text::Preview::draft(
                        ui.ctx(),
                        name.to_owned(),
                        move || Ok(copy.read()?.bytes.to_vec()),
                    ));
                }
            }
            Load::Failed(why) => {
                let ink = ui.visuals().error_fg_color;
                let label = RichText::new(format!("{name}: {why}")).small().color(ink);
                ui.add(Label::new(label).wrap());
            }
        }
        off.clicked()
    }
}

/// Sends an answer with the files of each question. Nothing stays of them unless it counts.
pub(super) fn answer(
    chats: &Chats,
    (chat, item): (Uuid, Uuid),
    mut picked: Vec<Picked>,
    files: &[Vec<Copy>],
) -> io::Result<bool> {
    let mut kept = vec![];
    let result = (|| {
        for (picked, files) in picked.iter_mut().zip(files) {
            let mut laid = vec![];
            // One after the other: together they can be too large to hold.
            for file in files {
                let id = file.read()?.upload(chats, chat)?;
                kept.push(id);
                laid.push(chats.lay_file(chat, id)?);
            }
            picked.other += &files::notes(&laid);
        }
        chats.renew_attachments(chat, &kept)?;
        chats.answer_ask(chat, item, &Answer::Picked(mem::take(&mut picked)))
    })();
    if !matches!(result, Ok(true)) {
        chats.discard_unused_attachments(chat, kept);
    }
    result
}

#[cfg(test)]
mod tests;
