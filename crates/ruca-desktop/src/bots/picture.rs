//! Fetch and downsample visible, owner-approved portraits off the frame
//! thread. Version checks protect another writer's more recent selection.
use super::{Icon, catalog::Listed, controls, icons, theme};
use crate::job::Job;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use eframe::egui::{self, ColorImage, Context, TextureHandle, Ui};
use ruca_sessions::{
    Store, Uuid,
    chat::bots::{Bot, avatar},
};
use std::{
    collections::HashMap,
    io,
    time::{Duration, Instant},
};

struct Thumbnail {
    version: u64,
    pixels: Option<ColorImage>,
}

fn thumbnail(encoded: &str) -> io::Result<ColorImage> {
    let bytes = STANDARD.decode(encoded).map_err(io::Error::other)?;
    // avatar::load_file and Chats::bot_avatar already validated dimensions,
    // format, allocation limits and byte length before this conversion.
    let image = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
        .map_err(io::Error::other)?
        .thumbnail(128, 128)
        .to_rgba8();
    Ok(ColorImage::from_rgba_unmultiplied(
        [image.width() as usize, image.height() as usize],
        &image,
    ))
}

fn read(store: &Store, id: Uuid) -> io::Result<Thumbnail> {
    let value = store.chats()?.bot_avatar(id)?;
    Ok(Thumbnail {
        version: value.version,
        pixels: value.png.as_deref().map(thumbnail).transpose()?,
    })
}

fn texture(ctx: &Context, id: Uuid, pixels: ColorImage) -> TextureHandle {
    ctx.load_texture(format!("bot-{id}"), pixels, egui::TextureOptions::LINEAR)
}

#[derive(Default)]
pub(crate) struct Pictures {
    cache: HashMap<Uuid, (Instant, Option<TextureHandle>)>,
    pending: Option<(Uuid, Job<Thumbnail>)>,
    editor: Option<Editor>,
}

impl Pictures {
    /// What a bot's chat without messages shows, as Orca greets there: its picture, name and purpose.
    pub(crate) fn greet(&mut self, ui: &mut Ui, sessions: &Store, bot: &Bot) {
        let p = theme::palette(ui.ctx());
        ui.add_space(24.);
        ui.vertical_centered(|ui| {
            let (area, _) = ui.allocate_exact_size(egui::Vec2::splat(56.), egui::Sense::hover());
            self.paint(ui, sessions, bot, area, p.foreground);
            let title = format!("Start a chat with {}", bot.role.name);
            ui.label(egui::RichText::new(title).size(14.).strong());
            ui.label(egui::RichText::new(&bot.role.purpose).size(12.).weak());
        });
    }

    pub(super) fn retain(&mut self, rows: &[Listed]) {
        self.cache
            .retain(|id, _| rows.iter().any(|row| row.bot.id == *id));
    }

    pub(super) fn paint(
        &mut self,
        ui: &Ui,
        sessions: &Store,
        bot: &Bot,
        area: egui::Rect,
        ink: egui::Color32,
    ) {
        if !ui.is_rect_visible(area) {
            return;
        }
        if let Some((id, job)) = &self.pending
            && let Some(result) = job.poll()
        {
            let preview = result
                .ok()
                .and_then(|v| v.pixels)
                .map(|pixels| texture(ui.ctx(), *id, pixels));
            self.cache.insert(*id, (Instant::now(), preview));
            self.pending = None;
            ui.ctx().request_repaint();
        }
        if self.pending.is_none()
            && self
                .cache
                .get(&bot.id)
                .is_none_or(|(at, _)| at.elapsed() >= Duration::from_secs(60))
        {
            let store = sessions.clone();
            let id = bot.id;
            self.pending = Some((id, Job::start(ui.ctx(), move || read(&store, id))));
        }
        if let Some((_, Some(handle))) = self.cache.get(&bot.id) {
            egui::Image::new(handle)
                .corner_radius((area.width() * 0.25) as u8)
                .paint_at(ui, area);
        } else {
            icons::paint_agent(
                ui.painter(),
                area,
                &format!("{:?}", bot.provider).to_lowercase(),
                ink,
            );
        }
    }

    pub(super) fn edit(&mut self, ctx: &Context, sessions: &Store, bot: &Bot) {
        self.editor = Some(Editor::open(ctx, sessions, bot));
    }

    pub(super) fn dialog(&mut self, ctx: &Context, sessions: &Store) {
        let Some(editor) = &mut self.editor else {
            return;
        };
        if let Some(result) = editor.saving.as_ref().and_then(Job::poll) {
            editor.saving = None;
            match result {
                Ok(_) => {
                    self.cache.remove(&editor.id);
                    self.pending = None;
                    self.editor = None;
                    ctx.request_repaint();
                    return;
                }
                Err(e) => editor.error = Some(e.to_string()),
            }
        }
        if editor.show(ctx, sessions) {
            self.editor = None;
        }
    }
}

struct Editor {
    id: Uuid,
    picker: Uuid,
    name: String,
    reading: Option<Job<Thumbnail>>,
    loading: Option<Job<(String, ColorImage)>>,
    saving: Option<Job<u64>>,
    version: Option<u64>,
    current: Option<TextureHandle>,
    draft: Option<Option<String>>,
    error: Option<String>,
}

impl Editor {
    fn open(ctx: &Context, sessions: &Store, bot: &Bot) -> Self {
        let store = sessions.clone();
        let id = bot.id;
        Self {
            id,
            picker: Uuid::new_v4(),
            name: bot.role.name.clone(),
            reading: Some(Job::start(ctx, move || read(&store, id))),
            loading: None,
            saving: None,
            version: None,
            current: None,
            draft: None,
            error: None,
        }
    }

    fn show(&mut self, ctx: &Context, sessions: &Store) -> bool {
        if let Some(result) = self.reading.as_ref().and_then(Job::poll) {
            self.reading = None;
            match result {
                Ok(image) => {
                    self.version = Some(image.version);
                    self.current = image.pixels.map(|pixels| texture(ctx, self.id, pixels));
                }
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        if let Some(result) = self.loading.as_ref().and_then(Job::poll) {
            self.loading = None;
            match result {
                Ok((encoded, pixels)) => {
                    self.draft = Some(Some(encoded));
                    self.current = Some(texture(ctx, self.id, pixels));
                    self.error = None;
                }
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        let p = theme::palette(ctx);
        let ready = self.version.is_some() && self.loading.is_none() && self.saving.is_none();
        let modal = egui::Modal::new(egui::Id::new(("bot-picture", self.id)))
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                controls::dialog_width(ui, 374.);
                ui.heading("Bot picture");
                ui.label(&self.name);
                ui.horizontal(|ui| {
                    if let Some(texture) = &self.current {
                        ui.add(
                            egui::Image::new(texture)
                                .fit_to_exact_size(egui::vec2(72., 72.))
                                .corner_radius(16),
                        );
                    } else {
                        ui.add(icons::widget(Icon::Bot, 52., p.muted_foreground));
                    }
                    ui.vertical(|ui| {
                        ui.weak("Square PNG, 512 to 2000 pixels, up to 2 MiB.");
                        ui.horizontal(|ui| {
                            let choose = ui.add_enabled(ready, egui::Button::new("Choose PNG…"));
                            if let Some(path) = crate::picker::file(
                                ctx,
                                self.picker,
                                choose.clicked(),
                                Some(("PNG", &["png"])),
                            ) {
                                self.loading = Some(Job::start(ctx, move || {
                                    let encoded = avatar::load_file(&path)?;
                                    let pixels = thumbnail(&encoded)?;
                                    Ok((encoded, pixels))
                                }));
                            }
                            if ui
                                .add_enabled(
                                    ready && self.current.is_some(),
                                    egui::Button::new("Remove picture"),
                                )
                                .clicked()
                            {
                                self.draft = Some(None);
                                self.current = None;
                                self.error = None;
                            }
                        });
                    });
                });
                if let Some(error) = &self.error {
                    ui.colored_label(p.destructive, error);
                }
                if self.reading.is_some() || self.loading.is_some() || self.saving.is_some() {
                    crate::motion::spinner(ui);
                }
                ui.horizontal(|ui| {
                    if controls::primary_button(
                        ui,
                        ready && self.loading.is_none() && self.draft.is_some(),
                        "Save",
                    )
                    .clicked()
                        && let (Some(version), Some(encoded)) = (self.version, self.draft.clone())
                    {
                        let id = self.id;
                        let store = sessions.clone();
                        self.saving = Some(Job::start(ctx, move || {
                            store
                                .chats()?
                                .set_bot_avatar(id, version, encoded.as_deref())
                        }));
                    }
                    if controls::ghost_button(ui, self.saving.is_none(), "Cancel").clicked() {
                        ui.close();
                    }
                });
            });
        modal.should_close() && self.saving.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruca_sessions::chat::{Provider, bots::Role};

    #[test]
    fn picked_portraits_use_the_validated_snapshot_and_stale_removal_preserves_a_later_choice()
    -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let sessions = Store::at(&root.path().join("profile"))?;
        let chats = sessions.chats()?;
        let bot = chats.register_bot(
            root.path(),
            Provider::Codex,
            Role {
                name: "Preview".into(),
                purpose: "Test previews".into(),
                watches: None,
                does: None,
                reports: None,
            },
        )?;
        let image = root.path().join("owner.png");
        image::DynamicImage::new_rgba8(512, 512)
            .save(&image)
            .map_err(io::Error::other)?;
        let encoded = avatar::load_file(&image)?;
        let first = chats.set_bot_avatar(bot, 0, Some(&encoded))?;
        let preview = read(&sessions, bot)?;
        assert_eq!(preview.version, first);
        assert_eq!(preview.pixels.unwrap().size, [128, 128]);
        image::DynamicImage::new_rgb8(600, 600)
            .save(&image)
            .map_err(io::Error::other)?;
        let second = chats.set_bot_avatar(bot, first, Some(&avatar::load_file(&image)?))?;
        assert!(chats.set_bot_avatar(bot, first, None).is_err());
        assert_eq!(read(&sessions, bot)?.version, second);
        chats.set_bot_avatar(bot, second, None)?;
        assert!(read(&sessions, bot)?.pixels.is_none());
        assert!(image.exists());
        Ok(())
    }
}
