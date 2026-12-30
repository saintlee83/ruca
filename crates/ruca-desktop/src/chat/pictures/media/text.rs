//! A bounded, read-only preview. Do not parse markup, launch a file or
//! put a partial attachment on the clipboard as if it were complete.

use super::{Load, Scope, local};
use crate::{controls, icons::Icon, image_decode::Revision, job::Job, toast};
use eframe::egui::{self, Context, TextStyle, Ui};
use ruca_sessions::{
    Uuid,
    chat::attachments::{MAX_BYTES, READ_CHUNK},
};
use std::{io, path::PathBuf};

const MAX_LINE: usize = 2048;

pub(super) enum Source {
    Draft(String),
    /// A chip names the private copy as it is printed in the message. In a group,
    /// the attachment belongs to a bot's chat, independently of the room ID.
    Copy {
        owner: Uuid,
        id: Uuid,
        name: String,
    },
    Saved {
        id: Uuid,
        name: String,
    },
    Local {
        path: PathBuf,
        message: (Uuid, bool),
    },
}

impl Source {
    fn name(&self) -> String {
        match self {
            Self::Draft(name) | Self::Saved { name, .. } | Self::Copy { name, .. } => name.clone(),
            Self::Local { path, .. } => path.display().to_string(),
        }
    }
}

pub(in crate::chat) struct Text {
    pub(in crate::chat) body: String,
    lines: Vec<usize>,
    pub(in crate::chat) partial: bool,
    pub(in crate::chat) includable: bool,
    revision: Option<Revision>,
}

impl Text {
    pub(in crate::chat) fn new(mut bytes: Vec<u8>, partial: bool) -> io::Result<Self> {
        let partial = partial || bytes.len() > READ_CHUNK;
        bytes.truncate(READ_CHUNK);
        if let Err(error) = std::str::from_utf8(&bytes)
            && partial
            && error.error_len().is_none()
        {
            bytes.truncate(error.valid_up_to());
        }
        let body = String::from_utf8(bytes)
            .ok()
            .filter(|s| {
                !s.chars()
                    .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t'))
            })
            .ok_or_else(|| io::Error::other("This attachment is not readable UTF-8 text."))?;
        let mut lines = vec![0];
        // Split unusually long lines on scalar boundaries. Virtualization
        // then bounds one galley without hiding the rest of a line.
        let mut width = 0;
        for (byte, ch) in body.char_indices() {
            if ch == '\n' {
                lines.push(byte + 1);
                width = 0;
            } else {
                if width == MAX_LINE {
                    lines.push(byte);
                    width = 0;
                }
                width += 1;
            }
        }
        Ok(Self {
            includable: !partial && crate::chat::documents::eligible(&body),
            body,
            lines,
            partial,
            revision: None,
        })
    }

    pub(in crate::chat) fn show(&self, ui: &mut Ui) {
        if self.partial {
            ui.label("Showing the first 256 KiB. Copy is disabled for partial previews.");
        }
        let height = ui.text_style_height(&TextStyle::Monospace);
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show_rows(ui, height, self.lines.len(), |ui, rows| {
                for i in rows {
                    let end = self.lines.get(i + 1).copied().unwrap_or(self.body.len());
                    let line = self.body[self.lines[i]..end].trim_end_matches(['\r', '\n']);
                    ui.add(
                        egui::Label::new(egui::RichText::new(line).monospace())
                            .extend()
                            .selectable(true),
                    );
                }
            });
    }
}

pub(in crate::chat) struct Preview {
    pub(super) source: Source,
    data: Load<Body>,
}

enum Body {
    Words(Text),
    Picture(egui::TextureHandle),
    Binary(String),
}

impl Body {
    fn from_bytes(ctx: &Context, name: &str, bytes: Vec<u8>) -> Self {
        // Decode from the verified bytes, not from a path named by the message.
        let path = std::path::Path::new(name);
        let decoded = if super::data::is_heif(&bytes) {
            super::data::heic(&bytes).ok()
        } else if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
        {
            crate::markdown::diagrams::picture(&bytes).ok()
        } else if matches!(local::kind(path), Some(local::Kind::Image))
            || image::guess_format(&bytes).is_ok()
        {
            crate::image_decode::decode(&bytes).ok()
        } else {
            None
        };
        if let Some(image) = decoded {
            let image = if image.width().max(image.height()) > 2000 {
                image.thumbnail(2000, 2000)
            } else {
                image
            };
            let size = [image.width() as usize, image.height() as usize];
            let pixels = egui::ColorImage::from_rgba_unmultiplied(size, image.to_rgba8().as_raw());
            return Self::Picture(ctx.load_texture(
                "Attachment preview",
                pixels,
                egui::TextureOptions::LINEAR,
            ));
        }
        let prefix = &bytes[..bytes.len().min(READ_CHUNK)];
        if let Ok(text) = Text::new(prefix.to_owned(), bytes.len() > READ_CHUNK) {
            return Self::Words(text);
        }
        let mut shown = format!("{} bytes\n", bytes.len());
        for (index, row) in bytes.chunks(16).take(32).enumerate() {
            use std::fmt::Write;
            let _ = write!(shown, "\n{:08X}  ", index * 16);
            for byte in row {
                let _ = write!(shown, "{byte:02X} ");
            }
        }
        if bytes.len() > 512 {
            shown.push_str("\n…");
        }
        Self::Binary(shown)
    }
}

impl Preview {
    /// A draft has no attachment ID. This view cannot approve sending anything.
    pub(in crate::chat) fn draft(
        ctx: &Context,
        name: String,
        read: impl FnOnce() -> io::Result<Vec<u8>> + Send + 'static,
    ) -> Self {
        let draw = ctx.clone();
        let source = Source::Draft(name.clone());
        let job = Job::start(ctx, move || Ok(Body::from_bytes(&draw, &name, read()?)));
        Self {
            source,
            data: Load::Reading(job),
        }
    }

    pub(super) fn new(ctx: &Context, scope: Scope<'_>, source: Source) -> Self {
        let job = match &source {
            Source::Draft(_) => unreachable!("draft previews have their own reader"),
            Source::Copy { owner, id, name } => {
                let (draw, store, owner, id, name) = (
                    ctx.clone(),
                    scope.sessions.clone(),
                    *owner,
                    *id,
                    name.clone(),
                );
                Job::start(ctx, move || {
                    let (item, bytes) = store.chats()?.verified_attachment(owner, id, MAX_BYTES)?;
                    if ruca_sessions::chat::files::name(&item.name) != name {
                        return Err(io::Error::other("This attachment changed."));
                    }
                    Ok(Body::from_bytes(&draw, &name, bytes))
                })
            }
            Source::Saved { id, name } => {
                let draw = ctx.clone();
                let (id, chat, name, store) =
                    (*id, scope.owner, name.clone(), scope.sessions.clone());
                Job::start(ctx, move || {
                    let chats = store.chats()?;
                    let (item, bytes) = chats.verified_attachment(chat, id, MAX_BYTES)?;
                    if item.name != name {
                        return Err(io::Error::other("This attachment changed."));
                    }
                    let preview = Body::from_bytes(&draw, &name, bytes);
                    if matches!(&preview, Body::Words(text) if text.includable) {
                        chats.attachment_drafted(chat, id)?;
                    }
                    Ok(preview)
                })
            }
            Source::Local { path, .. } => {
                let (root, path) = (local::root(scope.files), path.clone());
                Job::start(ctx, move || {
                    let root = root?;
                    let revision = Revision::read(&root, &path)
                        .ok_or_else(|| io::Error::other("This file is unavailable."))?;
                    let mut text = Text::new(local::read(&root, &path, READ_CHUNK)?, false)?;
                    text.revision = Some(revision);
                    Ok(Body::Words(text))
                })
            }
        };
        Self {
            source,
            data: Load::Reading(job),
        }
    }

    pub fn show(
        &mut self,
        host: &Ui,
        scope: Option<Scope<'_>>,
        documents: Option<&mut crate::chat::documents::Documents>,
    ) -> bool {
        self.data.poll();
        if let Source::Local { path, .. } = &self.source
            && let Load::Ready(Body::Words(text)) = &self.data
            && scope.and_then(|s| s.files).is_none_or(|files| {
                Revision::outdated(host.ctx(), files, path, text.revision.as_ref()).unwrap_or(true)
            })
        {
            self.data = Load::Failed("The file changed. Open the attachment again.".into());
        }
        let ctx = host.ctx();
        let size = ctx.screen_rect().size();
        let mut close = false;
        let dialog = egui::Modal::new(host.id().with("chat-text-preview"))
            .frame(controls::dialog_frame(ctx).inner_margin(14))
            .show(ctx, |ui| {
                ui.set_width((size.x - 60.).clamp(230., 940.));
                ui.set_height((size.y - 96.).clamp(128., 660.));
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        close =
                            controls::small_icon_button(ui, Icon::Close, "Close preview").clicked();
                        if let Load::Ready(Body::Words(text)) = &self.data
                            && controls::ghost_button(ui, !text.partial, "Copy contents").clicked()
                        {
                            toast::copy(ctx, text.body.clone(), "contents");
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.add(
                                egui::Label::new(egui::RichText::new(self.source.name()).strong())
                                    .truncate(),
                            );
                        });
                    });
                });
                ui.separator();
                match &self.data {
                    Load::Reading(_) => {
                        crate::motion::spinner(ui);
                    }
                    Load::Failed(why) => {
                        ui.colored_label(ui.visuals().error_fg_color, why);
                    }
                    Load::Ready(Body::Binary(hex)) => {
                        ui.weak("This attachment is not readable UTF-8 text. Showing the first 512 bytes in hexadecimal.");
                        egui::ScrollArea::both().show(ui, |ui| {
                            ui.monospace(hex);
                        });
                    }
                    Load::Ready(Body::Picture(texture)) => {
                        let size = texture.size_vec2();
                        let fit = size * (ui.available_size() / size).min_elem().clamp(0.01, 1.);
                        ui.image((texture.id(), fit));
                    }
                    Load::Ready(Body::Words(text)) => {
                        if let (Some(target), Some(docs), Source::Saved { id, name }) =
                            (scope, documents, &self.source)
                        {
                            let info = if text.includable {
                                crate::chat::documents::EXPLANATION
                            } else {
                                crate::chat::documents::LIMIT_NOTICE
                            };
                            ui.label(info);
                            if controls::ghost_button(ui, text.includable, "Include contents")
                                .clicked()
                            {
                                docs.include_saved(target.owner, *id, name.clone(), &text.body);
                                close = true;
                            }
                        }
                        text.show(ui);
                    }
                }
            });
        close || dialog.should_close()
    }
}

#[test]
fn binary_data_is_rejected_and_a_truncated_utf8_character_is_never_copied() {
    assert!(Text::new(b"abc\0def".to_vec(), false).is_err());
    assert!(Text::new(vec![0xff], false).is_err());
    let mut bytes = vec![b'A'; READ_CHUNK - 1];
    bytes.extend("한글".as_bytes());
    let text = Text::new(bytes, false).unwrap();
    assert!(text.partial);
    assert_eq!(text.body.len(), READ_CHUNK - 1);
    let long = format!("{}tail", "한".repeat(MAX_LINE));
    let preview = Text::new(long.as_bytes().to_owned(), false).unwrap();
    assert_eq!(&preview.body[preview.lines[1]..], "tail");
    assert_eq!(preview.body, long);
    assert!(Text::new("원본\r\n".as_bytes().to_vec(), false).is_ok());
}
