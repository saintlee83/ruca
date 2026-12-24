//! Only image IDs explicitly selected for a manual turn are delivered to its provider.
use super::{
    Provider, Uuid, attachments, db_err, invalid,
    steps::{self, Step},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use image::{ImageFormat, ImageReader, Limits};
use rusqlite::{Connection, Transaction, TransactionBehavior};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs,
    io::{self, Cursor, Write},
    path::{Path, PathBuf},
    process::Command,
};

const IMAGE_BYTES: u64 = 8 * 1024 * 1024;

struct Image {
    name: String,
    format: ImageFormat,
    bytes: Vec<u8>,
}

fn load(db: &Connection, chat: Uuid, id: Uuid, remaining: u64) -> io::Result<Image> {
    let item = attachments::get(db, chat, id)?;
    if !item.ready || item.size == 0 || item.size > remaining {
        return Err(invalid("Choose completed images totaling at most 8 MiB"));
    }
    let bytes = attachments::verified_bytes(db, &item)?;
    let format = match image::guess_format(&bytes) {
        Ok(f @ (ImageFormat::Jpeg | ImageFormat::Png)) => f,
        _ => return Err(invalid("Choose a PNG or JPEG image")),
    };
    Ok(Image {
        name: item.name,
        format,
        bytes,
    })
}

fn verify_pixels(image: &Image) -> io::Result<()> {
    check_image(&image.bytes, image.format)
}

pub(super) fn check_image(bytes: &[u8], format: ImageFormat) -> io::Result<()> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(64 * 1024 * 1024);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    reader
        .decode()
        .map_err(|_| invalid("Invalid image or image dimensions exceed the decoder limits"))?;
    Ok(())
}
impl super::Chats {
    pub fn attachment_preview(
        &self,
        chat: Uuid,
        id: Uuid,
        limit: u64,
    ) -> io::Result<(String, &'static str, Vec<u8>)> {
        let image = load(&self.db, chat, id, limit.min(attachments::MAX_BYTES))?;
        verify_pixels(&image)?;
        Ok((image.name, image.format.to_mime_type(), image.bytes))
    }
}

pub(super) fn validate(db: &Connection, chat: Uuid, ids: &[Uuid]) -> io::Result<()> {
    if ids.len() > 4 || ids.iter().collect::<HashSet<_>>().len() != ids.len() {
        return Err(invalid("Choose up to four different image attachments"));
    }
    let mut remaining = IMAGE_BYTES;
    for &id in ids {
        let image = load(db, chat, id, remaining)?;
        remaining -= image.bytes.len() as u64;
        verify_pixels(&image)?;
    }
    Ok(())
}

/// The room pictures the agent made leave for what the user attaches.
const LEFT_FREE: u64 = 32 * 1024 * 1024;

/// Keeps the pictures the agent made in a turn with those of its messages. One that cannot be kept
/// is said to be so in its step and costs the turn nothing.
pub(super) fn keep(db: &Connection, turn: Uuid, steps: &mut [Step]) {
    for step in steps {
        let Some(made) = step.made.take().filter(|_| step.image.is_none()) else {
            continue;
        };
        match store(db, turn, &made) {
            Ok(id) => step.image = Some(id),
            Err(error) => {
                step.action = steps::NO_PREVIEW.into();
                let saved = step.output.take().map(|path| format!("\n{path}"));
                step.output = Some(format!("{error}{}", saved.unwrap_or_default()));
            }
        }
    }
}

fn store(db: &Connection, turn: Uuid, made: &str) -> io::Result<Uuid> {
    if made.len() as u64 > IMAGE_BYTES.div_ceil(3) * 4 {
        return Err(invalid("The image is larger than 8 MiB."));
    }
    let bytes = STANDARD
        .decode(made)
        .map_err(|_| invalid("The agent sent no readable image."))?;
    let suffix = attachments::temporary_image_suffix(&bytes)?;
    let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate).map_err(db_err)?;
    let chat: String = tx
        .query_row(
            "SELECT chat FROM turns WHERE session=?",
            [turn.to_string()],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    let chat = chat.parse().map_err(io::Error::other)?;
    if attachments::free(&tx)? < bytes.len() as u64 + LEFT_FREE {
        return Err(invalid(
            "Ruca's attachment storage has no room for the image. Remove attachments to see the next one.",
        ));
    }
    let id = attachments::store(&tx, chat, &format!("Generated image{suffix}"), &bytes)?;
    tx.commit().map_err(db_err)?;
    Ok(id)
}

pub(super) struct ImageFiles {
    directory: PathBuf,
    paths: Vec<PathBuf>,
}
impl ImageFiles {
    pub(super) fn paths(&self) -> &[PathBuf] {
        &self.paths
    }
    pub(super) fn add_args(&self, command: &mut Command, flag: &str) {
        for path in &self.paths {
            command.arg(flag).arg(path);
        }
    }
}
impl Drop for ImageFiles {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.directory);
    }
}

pub(super) const DIRECTORY: &str = "provider-images";
pub(crate) fn cleanup(session_dir: &Path) -> io::Result<()> {
    match fs::remove_dir_all(session_dir.join(DIRECTORY)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

pub(super) enum Message {
    Stdin(String),
    Gemini(Vec<Value>),
}

/// A line of Claude's streamed input.
pub(super) fn user_message(content: Value) -> String {
    let message = json!({"type":"user","message":{"role":"user","content":content},"parent_tool_use_id":null});
    format!("{message}\n")
}

pub(super) fn input(
    db: &Connection,
    chat: Uuid,
    provider: Provider,
    ids: &[Uuid],
    prompt: String,
    session_dir: &Path,
) -> io::Result<(Message, Option<ImageFiles>)> {
    if ids.is_empty() {
        return Ok((Message::Stdin(prompt), None));
    }
    let mut files = match provider {
        Provider::Codex | Provider::OpenCode => {
            let directory = session_dir.join(DIRECTORY);
            crate::private::directory(&directory)?;
            Some(ImageFiles {
                directory,
                paths: vec![],
            })
        }
        _ => None,
    };
    let mut blocks = Vec::new();
    let mut remaining = IMAGE_BYTES;
    for &id in ids {
        let image = load(db, chat, id, remaining)?;
        remaining -= image.bytes.len() as u64;
        if let Some(files) = &mut files {
            let suffix = if image.format == ImageFormat::Png {
                "png"
            } else {
                "jpg"
            };
            let path = files.directory.join(format!("{id}.{suffix}"));
            let mut options = fs::File::options();
            options.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            options.open(&path)?.write_all(&image.bytes)?;
            files.paths.push(path);
        } else if matches!(provider, Provider::Gemini | Provider::Copilot) {
            blocks.push(
                json!({"type":"image","mimeType":image.format.to_mime_type(),
                "data":STANDARD.encode(image.bytes)}),
            );
        } else {
            blocks.push(json!({"type":"image", "source":{"type":"base64",
                "media_type":image.format.to_mime_type(), "data":STANDARD.encode(image.bytes)}}));
        }
    }
    if files.is_some() {
        Ok((Message::Stdin(prompt), files))
    } else {
        blocks.push(json!({"type":"text","text":prompt}));
        if matches!(provider, Provider::Gemini | Provider::Copilot) {
            return Ok((Message::Gemini(blocks), None));
        }
        Ok((Message::Stdin(user_message(blocks.into())), None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    #[test]
    fn what_cannot_be_kept_of_a_made_picture_is_said_in_its_step_alone() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let chats = Store::at(&root.path().join("profile"))?.chats()?;
        let (chat, turn) = (chats.create(root.path(), Provider::Codex)?, Uuid::new_v4());
        chats
            .db
            .execute(
                "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'','running',1)",
                [chat.to_string(), turn.to_string()],
            )
            .map_err(db_err)?;
        let mut png = Cursor::new(vec![]);
        let picture = image::RgbImage::new(4, 4);
        picture.write_to(&mut png, ImageFormat::Png).unwrap();
        let png = STANDARD.encode(png.get_ref());
        let tell = |id: &str, made: &str| {
            let event = json!({"type":"item.completed","item":{"type":"image_generation",
                "id":id,"status":"completed","result":made,"saved_path":"/codex/a.png"}});
            let mut steps = vec![];
            steps::observe(&mut steps, Provider::Codex, &event, 1);
            keep(&chats.db, turn, &mut steps);
            steps.pop().unwrap()
        };
        let whole = tell("a", &png);
        assert!(whole.image.is_some() && whole.made.is_none());
        let large = "A".repeat(IMAGE_BYTES as usize * 4 / 3 + 8);
        let text = STANDARD.encode("<svg/>");
        for (made, why) in [
            (&*large, "8 MiB"),
            ("not base64", "readable"),
            (&*text, "PNG or JPEG"),
            (&png[..40], "Invalid image"),
        ] {
            let step = tell("b", made);
            assert_eq!((&*step.action, step.image), (steps::NO_PREVIEW, None));
            let said = step.output.unwrap();
            assert!(
                said.contains(why) && said.ends_with("\n/codex/a.png"),
                "{said}"
            );
        }
        assert_eq!(chats.attachments(chat)?.len(), 1);
        // The last of the storage is left to what the user attaches.
        for _ in 0..2 {
            let full =
                "INSERT INTO chat_attachments(id,chat,name,size,updated) VALUES(?,'','a',?,0)";
            let size = 48 * 1024 * 1024;
            chats
                .db
                .execute(full, rusqlite::params![Uuid::new_v4().to_string(), size])
                .map_err(db_err)?;
        }
        assert!(tell("c", &png).output.unwrap().contains("no room"));
        assert!(chats.attachment_start(chat, "mine.png", 9, None).is_ok());
        Ok(())
    }
}
