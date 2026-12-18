//! Only image IDs explicitly selected for a manual turn are delivered to its provider.
use super::{Provider, Uuid, attachments, db_err, invalid};
use base64::{Engine, engine::general_purpose::STANDARD};
use image::{ImageFormat, ImageReader, Limits};
use rusqlite::Connection;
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
    let mut bytes = Vec::with_capacity(item.size as usize);
    let mut query = db
        .prepare("SELECT pos,data FROM chat_attachment_chunks WHERE id=? ORDER BY pos")
        .map_err(db_err)?;
    let mut rows = query.query([id.to_string()]).map_err(db_err)?;
    while let Some(row) = rows.next().map_err(db_err)? {
        let offset: usize = row.get(0).map_err(db_err)?;
        let chunk: Vec<u8> = row.get(1).map_err(db_err)?;
        if offset != bytes.len() || chunk.len() > item.size as usize - offset {
            return Err(invalid("Invalid stored attachment chunks"));
        }
        bytes.extend_from_slice(&chunk);
    }
    let digest = ring::digest::digest(&ring::digest::SHA256, &bytes);
    if bytes.len() != item.size as usize || item.sha256 != Some(hex::encode(digest)) {
        return Err(invalid("Stored attachment integrity check failed"));
    }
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

pub(super) struct ImageFiles {
    directory: PathBuf,
    paths: Vec<PathBuf>,
}
impl ImageFiles {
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

const DIRECTORY: &str = "provider-images";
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
        Provider::Claude | Provider::Gemini => None,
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
        } else if provider == Provider::Gemini {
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
        if provider == Provider::Gemini {
            return Ok((Message::Gemini(blocks), None));
        }
        let message = json!({"type":"user","message":{"role":"user","content":blocks},"parent_tool_use_id":null});
        Ok((Message::Stdin(format!("{message}\n")), None))
    }
}
