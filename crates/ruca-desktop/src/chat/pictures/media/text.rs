//! A bounded, read-only preview. Do not parse markup, launch a file or
//! put a partial attachment on the clipboard as if it were complete.

use super::{Load, Scope, local};
use crate::{controls, icons::Icon, image_decode::Revision, job::Job, toast};
use eframe::egui::{self, Context, TextStyle, Ui};
use ruca_sessions::{Uuid, chat::attachments::READ_CHUNK};
use std::{io, path::PathBuf};

const MAX_LINE: usize = 2048;

pub(super) enum Source {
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
            Self::Saved { name, .. } => name.clone(),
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

pub(super) struct Preview {
    pub source: Source,
    data: Load<Text>,
}

impl Preview {
    pub fn new(ctx: &Context, scope: Scope<'_>, source: Source) -> Self {
        let job = match &source {
            Source::Saved { id, name } => {
                let (id, chat, name, store) =
                    (*id, scope.owner, name.clone(), scope.sessions.clone());
                Job::start(ctx, move || {
                    let chats = store.chats()?;
                    let (item, bytes) = chats.read_attachment(chat, id, 0, READ_CHUNK)?;
                    let (item, bytes) =
                        if item.size <= ruca_sessions::chat::attachments::CHUNK as u64 {
                            chats.verified_attachment(
                                chat,
                                id,
                                ruca_sessions::chat::attachments::CHUNK as u64,
                            )?
                        } else {
                            (item, bytes)
                        };
                    if item.name != name || !item.ready {
                        return Err(io::Error::other("This attachment changed."));
                    }
                    let text = Text::new(bytes, item.size > READ_CHUNK as u64)?;
                    if text.includable {
                        // Before the button for it is there, so that it can't be gone by then.
                        chats.attachment_drafted(chat, id)?;
                    }
                    Ok(text)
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
                    Ok(text)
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
            && let Load::Ready(text) = &self.data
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
                        if let Load::Ready(text) = &self.data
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
                    Load::Ready(text) => {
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
