//! Store only a small, fixed-size thumbnail in the desktop profile. A
//! project mark never retains the chosen file path or reads it on startup.
use super::{Job, Path, Project, controls, egui, project_badges, theme};
use base64::{Engine, engine::general_purpose::STANDARD};
use egui::{Color32, Rect, TextureHandle, Ui, vec2};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Read},
};
use unicode_segmentation::UnicodeSegmentation;

const SIDE: usize = 48;
const PIXELS: usize = SIDE * SIDE * 4;
const MAX_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Mark {
    glyph: String,
    color: Option<[u8; 3]>,
    /// Base64 RGBA8, centered in a 48 by 48 transparent square.
    thumbnail: Option<String>,
}

fn thumbnail(path: &Path) -> io::Result<String> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return Err(io::Error::other("Choose a regular PNG file up to 4 MiB."));
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("Choose a PNG file."));
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES
        || image::guess_format(&bytes).ok() != Some(image::ImageFormat::Png)
    {
        return Err(io::Error::other("Choose a PNG image up to 4 MiB."));
    }
    let image = crate::image_decode::decode(&bytes)?
        .thumbnail(SIDE as u32, SIDE as u32)
        .to_rgba8();
    let mut tile = image::RgbaImage::new(SIDE as u32, SIDE as u32);
    image::imageops::overlay(
        &mut tile,
        &image,
        ((SIDE as u32 - image.width()) / 2).into(),
        ((SIDE as u32 - image.height()) / 2).into(),
    );
    Ok(STANDARD.encode(tile.as_raw()))
}

fn texture(ctx: &egui::Context, encoded: &str) -> Option<TextureHandle> {
    if encoded.len() != PIXELS / 3 * 4 {
        return None;
    }
    let key = egui::Id::new(("project-thumbnail", encoded));
    if let Some(handle) = ctx.data(|d| d.get_temp(key)) {
        return Some(handle);
    }
    let bytes = STANDARD.decode(encoded).ok()?;
    if bytes.len() != PIXELS {
        return None;
    }
    let pixels = egui::ColorImage::from_rgba_unmultiplied([SIDE, SIDE], &bytes);
    let handle = ctx.load_texture(
        format!("project-mark-{key:?}"),
        pixels,
        egui::TextureOptions::LINEAR,
    );
    ctx.data_mut(|d| d.insert_temp(key, handle.clone()));
    Some(handle)
}

fn valid(glyph: &str) -> bool {
    glyph.len() <= 96 && glyph.graphemes(true).count() <= 2 && !glyph.chars().any(char::is_control)
}

impl Mark {
    pub(super) fn paint(ui: &Ui, rect: Rect, default: &(String, Color32), custom: Option<&Self>) {
        let Some(custom) = custom else {
            return project_badges::mark(ui, rect, &default.0, default.1);
        };
        if let Some(image) = custom
            .thumbnail
            .as_deref()
            .and_then(|encoded| texture(ui.ctx(), encoded))
        {
            egui::Image::new(&image).corner_radius(4).paint_at(ui, rect);
            return;
        }
        let glyph = custom.glyph.trim();
        let glyph = if glyph.is_empty() || !valid(glyph) {
            &default.0
        } else {
            glyph
        };
        let color = custom
            .color
            .map_or(default.1, |[r, g, b]| Color32::from_rgb(r, g, b));
        project_badges::mark(ui, rect, glyph, color);
    }
}

#[derive(Default)]
pub(crate) struct Editor {
    mark: Mark,
    pending: Option<Job<String>>,
    error: Option<String>,
}

impl Editor {
    pub(crate) fn read(settings: &crate::state::Settings, project: &Project) -> Self {
        Self {
            mark: settings.mark(&project.path).cloned().unwrap_or_default(),
            ..Self::default()
        }
    }

    pub(crate) fn validate(&self) -> io::Result<()> {
        if self.pending.is_some() {
            return Err(io::Error::other("Wait for the project image to load."));
        }
        if !valid(self.mark.glyph.trim()) {
            return Err(io::Error::other("Choose up to two letters or emoji."));
        }
        Ok(())
    }

    pub(crate) fn changed(&self, settings: &crate::state::Settings, project: &Project) -> bool {
        let saved = settings.mark(&project.path);
        self.pending.is_some() || self.typed() != saved.cloned().unwrap_or_default()
    }

    fn typed(&self) -> Mark {
        let mut value = self.mark.clone();
        value.glyph = value.glyph.trim().to_owned();
        value
    }

    /// What a save takes along.
    pub(crate) fn submit(&self) -> Self {
        Self {
            mark: self.typed(),
            ..Self::default()
        }
    }

    pub(crate) fn apply(&self, settings: &mut crate::state::Settings, project: &Project) {
        let key = project.path.to_string_lossy().into_owned();
        let value = self.typed();
        if value == Mark::default() {
            settings.project_marks.remove(&key);
        } else {
            settings.project_marks.insert(key, value);
        }
    }

    pub(crate) fn show(&mut self, ui: &mut Ui, project: &Project, default: &(String, Color32)) {
        if let Some(reply) = self.pending.as_ref().and_then(Job::poll) {
            self.pending = None;
            match reply {
                Ok(image) => {
                    self.mark.thumbnail = Some(image);
                    self.error = None;
                }
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        ui.horizontal_wrapped(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(40., 40.), egui::Sense::hover());
            Mark::paint(ui, rect, default, Some(&self.mark));
            if self.mark.thumbnail.is_none() {
                ui.add(
                    egui::TextEdit::singleline(&mut self.mark.glyph)
                        .hint_text(&default.0)
                        .desired_width(78.),
                )
                .widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::TextEdit, true, "Project initials")
                });
                let mut picked = String::new();
                controls::emoji_picker(ui, &mut picked);
                if !picked.is_empty() {
                    self.mark.glyph = picked;
                }
                if let Some(value) = controls::shortcodes(&self.mark.glyph) {
                    self.mark.glyph = value;
                }
                let mut rgb = self.mark.color.unwrap_or_else(|| {
                    let [r, g, b, _] = default.1.to_array();
                    [r, g, b]
                });
                let color = ui
                    .color_edit_button_srgb(&mut rgb)
                    .on_hover_text("Project color");
                controls::name(&color, "Project color");
                if color.changed() {
                    self.mark.color = Some(rgb);
                }
            } else if ui.button("Use initials").clicked() {
                self.mark.thumbnail = None;
            }
            let choose = ui.add_enabled(self.pending.is_none(), egui::Button::new("Choose PNG…"));
            if let Some(path) = crate::picker::file(
                ui.ctx(),
                ("project-mark", &project.path),
                choose.clicked(),
                Some(("PNG", &["png"])),
            ) {
                self.pending = Some(Job::start(ui.ctx(), move || thumbnail(&path)));
            }
            if ui.button("Reset icon").clicked() {
                *self = Self::default();
            }
            if self.pending.is_some() {
                crate::motion::spinner(ui);
            }
        });
        if let Some(error) = &self.error {
            ui.colored_label(theme::palette(ui.ctx()).destructive, error);
        }
        ui.weak("Use up to two letters, an emoji, or a PNG up to 4 MiB. Save to apply the icon.");
    }
}

impl crate::state::Settings {
    pub(crate) fn mark(&self, path: &Path) -> Option<&Mark> {
        self.project_marks.get(path.to_string_lossy().as_ref())
    }
}

pub(super) fn header(
    ui: &mut Ui,
    rect: Rect,
    project: &Project,
    default: &(String, Color32),
    custom: Option<&Mark>,
    count: usize,
) -> bool {
    Mark::paint(ui, rect, default, custom);
    let hit = ui.interact(
        rect,
        ui.id().with(("peek-project", &project.path)),
        egui::Sense::click(),
    );
    hit.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            true,
            format!("Project details · {}", project.name),
        )
    });
    let mut edit = false;
    egui::Popup::menu(&hit).show(|ui| {
        ui.set_width(260.);
        ui.horizontal(|ui| {
            let (tile, _) = ui.allocate_exact_size(vec2(34., 34.), egui::Sense::hover());
            Mark::paint(ui, tile, default, custom);
            ui.vertical(|ui| {
                ui.add(egui::Label::new(egui::RichText::new(&project.name).strong()).truncate());
                ui.weak(format!(
                    "{count} workspace{}",
                    if count == 1 { "" } else { "s" }
                ));
            });
        });
        let path = project.path.display().to_string();
        ui.add(egui::Label::new(egui::RichText::new(&path).font(theme::mono(11.))).wrap());
        ui.separator();
        if ui.button("Project Settings").clicked() {
            edit = true;
            ui.close();
        }
        if ui.button("Copy project path").clicked() {
            crate::toast::copy(ui.ctx(), path, "project path");
            ui.close();
        }
    });
    edit
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Store, configure_style, state::Settings};
    use egui_kittest::kittest::Queryable;
    #[test]
    fn a_project_thumbnail_is_bounded_and_independent_of_the_selected_file() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("project.png");
        let image = image::RgbaImage::from_pixel(48, 24, image::Rgba([12, 34, 56, 255]));
        image.save(&path).unwrap();
        let encoded = thumbnail(&path)?;
        fs::remove_file(&path)?;
        let raw = STANDARD.decode(&encoded).unwrap();
        assert_eq!(raw.len(), PIXELS);
        assert_eq!(raw[3], 0);
        assert_eq!(&raw[PIXELS / 2..PIXELS / 2 + 4], &[12, 34, 56, 255]);
        let ctx = egui::Context::default();
        assert_eq!(
            texture(&ctx, &encoded).unwrap().id(),
            texture(&ctx, &encoded).unwrap().id()
        );
        assert!(texture(&ctx, "broken").is_none());
        fs::write(&path, b"not a png")?;
        assert!(thumbnail(&path).is_err());
        fs::File::create(&path)?.set_len(MAX_BYTES + 1)?;
        assert!(thumbnail(&path).is_err());
        Ok(())
    }

    #[test]
    fn marks_are_saved_by_project_and_unicode_clusters_are_not_split() -> io::Result<()> {
        let mut state: Settings = serde_json::from_str("{}")?;
        let temp = tempfile::tempdir()?;
        let store = Store::new(temp.path().join("profile"));
        let path = temp.path().join("repo");
        fs::create_dir(&path)?;
        let project = store.add(&path)?;
        for glyph in ["각", "👩🏻‍💻", "AB", "레포"] {
            let mut edit = Editor::read(&state, &project);
            edit.mark.glyph = glyph.into();
            edit.mark.color = Some([46, 52, 94]);
            edit.validate()?;
            edit.apply(&mut state, &project);
            state = serde_json::from_str(&serde_json::to_string(&state)?)?;
            let mark = state.mark(&project.path).unwrap();
            assert_eq!(mark.glyph, glyph);
            assert_eq!(mark.color, Some([46, 52, 94]));
        }
        assert!(!valid("abc") && !valid("x\n"));
        Editor::default().apply(&mut state, &project);
        assert!(state.mark(&project.path).is_none());
        Ok(())
    }

    #[test]
    fn project_details_opens_the_correct_settings_page_without_collapsing_the_header()
    -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut h = crate::tests::window(tmp.path())?;
        configure_style(&h.ctx);
        let project = h.state().project.clone().unwrap();
        h.run_steps(4);
        h.get_by_label("Project details · project").click();
        h.run_steps(4);
        h.get_by_label("Project Settings").click();
        h.run_steps(4);
        assert!(!h.state().collapsed.contains(&project.path));
        assert_eq!(
            h.state().settings_project.as_ref().unwrap().project,
            project
        );
        Ok(())
    }
}
